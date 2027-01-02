#![cfg(feature = "test-support")]
//! Executable stdio contract checks. Requests wait for replies; no timing-dependent queue hooks.
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    os::unix::process::{CommandExt, ExitStatusExt},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc::{self, Receiver},
    time::Duration,
};

const REVIEWED_MODEL_NAME: &str = "voyageai/voyage-4-nano";
const REVIEWED_MODEL_REVISION: &str = "5fb34e870f49f19e79c94d5e118f5ee730133279";

fn emitted_document<'a>(data: &'a Value, item: &Value) -> &'a Value {
    let doc = item["doc"].as_u64().expect("emitted doc index") as usize;
    let documents = data["documents"].as_array().expect("document table");
    let entry = &documents[doc];
    assert_eq!(entry["ref"], doc);
    entry
}

fn fixture() -> Value {
    serde_json::from_str(include_str!("../fixtures/mcp/protocol.json")).unwrap()
}
/// Single-owner waitid(WNOWAIT) observes exit without reaping. The original PID/PGID
/// cannot be recycled until *after* this owner terminates the group and reaps it.
fn bounded_group_wait(child: &mut Child) -> (std::process::ExitStatus, bool) {
    let pid = child.id() as libc::pid_t;
    // Both spawn sites use CommandExt::process_group(0); a failed group setup
    // fails spawn. Do not probe getpgid here: Darwin can transiently report
    // ESRCH before a nonblocking waitid observes a fast child's exit.
    let deadline = std::time::Instant::now() + trellis::testing::HANG_BACKSTOP;
    let expired = loop {
        if std::time::Instant::now() >= deadline {
            break true;
        }
        let mut info = std::mem::MaybeUninit::<libc::siginfo_t>::zeroed();
        let status = unsafe {
            libc::waitid(
                libc::P_PID,
                pid as libc::id_t,
                info.as_mut_ptr(),
                libc::WEXITED | libc::WNOWAIT | libc::WNOHANG,
            )
        };
        assert_eq!(
            status,
            0,
            "non-reaping waitid failed: {}",
            std::io::Error::last_os_error()
        );
        if unsafe { info.assume_init().si_pid() } == pid {
            // A late scheduling resume must not make an over-deadline exit valid.
            break std::time::Instant::now() >= deadline;
        }
        std::thread::yield_now();
    };
    // This owner has never reaped the leader. Even if it exited, its PID and
    // process-group identity remain reserved until child.wait() below.
    unsafe { libc::kill(-pid, libc::SIGKILL) };
    let status = child.wait().unwrap();
    (status, expired)
}
/// Every reply, including every tool result, stays within the response cap;
/// only a `tools/list` catalog may use its separate, larger cap (#165).
fn assert_reply_cap(raw: &[u8]) {
    let value: Value = serde_json::from_slice(raw).expect("one JSON reply");
    let cap = if value.pointer("/result/tools").is_some_and(Value::is_array) {
        trellis::mcp::wire::CATALOG_BYTES
    } else {
        trellis::mcp::wire::RESPONSE_BYTES
    };
    assert!(
        raw.len() <= cap,
        "{}-byte reply exceeds its {cap}-byte cap",
        raw.len()
    );
}
#[test]
fn reply_cap_admits_only_a_catalog_past_the_response_cap() {
    let frame = |result: Value| {
        let mut line =
            serde_json::to_vec(&json!({"jsonrpc":"2.0","id":1,"result":result})).unwrap();
        line.push(b'\n');
        line
    };
    let large = "x".repeat(trellis::mcp::wire::RESPONSE_BYTES);
    let catalog = frame(json!({"tools":[{"name":large}]}));
    assert!(catalog.len() > trellis::mcp::wire::RESPONSE_BYTES);
    assert_reply_cap(&catalog);
    let tool_result = frame(json!({"structuredContent":{"data":large}}));
    assert!(std::panic::catch_unwind(|| assert_reply_cap(&tool_result)).is_err());
}
fn capture_file(path: &Path) -> Vec<u8> {
    let file = fs::File::open(path).unwrap();
    let mut bytes = Vec::new();
    file.take(65_537).read_to_end(&mut bytes).unwrap();
    assert!(
        bytes.len() <= 65_536,
        "subprocess output exceeded bounded capture"
    );
    bytes
}
/// Silence is established only after the reader has closed its sender. Timeout is
/// inconclusive and must fail, never count as an empty protocol transcript.
fn drain_stdout(lines: Receiver<Vec<u8>>) -> Vec<Vec<u8>> {
    let deadline = std::time::Instant::now() + trellis::testing::HANG_BACKSTOP;
    let mut captured = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "stdout reader did not reach EOF within 10 seconds"
        );
        match lines.recv_timeout(remaining) {
            Ok(line) => {
                assert_reply_cap(&line);
                captured.push(line);
                assert!(captured.len() <= 16, "too many stdout frames after EOF");
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return captured,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                panic!("stdout reader did not reach EOF within 10 seconds")
            }
        }
    }
}
fn connected_peer_pid(stream: &std::os::unix::net::UnixStream) -> Option<u32> {
    use std::os::fd::AsRawFd;
    #[cfg(target_os = "macos")]
    unsafe {
        let mut pid: libc::pid_t = 0;
        let mut len = std::mem::size_of_val(&pid) as libc::socklen_t;
        let rc = libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_LOCAL,
            libc::LOCAL_PEERPID,
            (&mut pid as *mut libc::pid_t).cast(),
            &mut len,
        );
        (rc == 0 && len as usize == std::mem::size_of_val(&pid) && pid > 0).then_some(pid as u32)
    }
    #[cfg(target_os = "linux")]
    unsafe {
        let mut cred: libc::ucred = std::mem::zeroed();
        let mut len = std::mem::size_of_val(&cred) as libc::socklen_t;
        let rc = libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut cred as *mut libc::ucred).cast(),
            &mut len,
        );
        (rc == 0 && len as usize == std::mem::size_of_val(&cred) && cred.pid > 0)
            .then_some(cred.pid as u32)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = stream;
        None
    }
}

fn private_socket_under(home: &Path) -> Option<PathBuf> {
    let mut dirs = vec![home.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir).ok()?.flatten() {
            let path = entry.path();
            if path.file_name().is_some_and(|name| name == "daemon.lock") {
                return Some(trellis::daemon::SocketPaths::new(path.parent()?.parent()?).socket);
            }
            if path.is_dir() {
                dirs.push(path);
            }
        }
    }
    None
}

fn owned_daemon_connection(home: &Path, pid: u32) -> Option<std::os::unix::net::UnixStream> {
    let stream = std::os::unix::net::UnixStream::connect(private_socket_under(home)?).ok()?;
    if connected_peer_pid(&stream) != Some(pid) {
        return None;
    }
    let output = Command::new("/bin/ps")
        .args(["-p", &pid.to_string(), "-o", "command="])
        .output()
        .ok()?;
    (output.status.success()
        && String::from_utf8_lossy(&output.stdout).trim()
            == format!("{} daemon", env!("CARGO_BIN_EXE_trellis")))
    .then_some(stream)
}

/// Signal only the elected binary that owns THIS fixture's private socket.
/// Leave a stale or ambiguous marker untouched rather than targeting a reused PID.
fn stop_fixture_daemon(home: &Path) {
    let marker = home.join("auto-daemon.pid");
    let Ok(raw) = fs::read_to_string(&marker) else {
        return;
    };
    let Ok(pid) = raw.parse::<u32>() else {
        return;
    };
    let Some(connection) = owned_daemon_connection(home, pid) else {
        return;
    };
    let socket = private_socket_under(home);
    let sent = trellis::testing::signal_daemon_marker(&marker, libc::SIGTERM).unwrap_or(false);
    if !sent {
        return;
    }
    let deadline = std::time::Instant::now() + trellis::testing::HANG_BACKSTOP;
    while std::time::Instant::now() < deadline {
        if owned_daemon_connection(home, pid).is_none() {
            let _ = fs::remove_file(&marker);
            // SIGTERM skipped the daemon's own socket cleanup (#1338).
            if let Some(socket) = socket {
                trellis::testing::remove_killed_daemon_socket(&socket);
            }
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    // No numeric-PID SIGKILL: a disconnected/replaced socket makes it ambiguous.
    drop(connection);
}

struct Peer {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<Vec<u8>>,
    stderr_path: PathBuf,
    reaped: bool,
    _home: tempfile::TempDir,
}
impl Peer {
    fn start(workspace: Option<&Path>) -> Self {
        Self::start_in(workspace, None)
    }
    fn start_in(workspace: Option<&Path>, cwd: Option<&Path>) -> Self {
        Self::start_with_phase(workspace, cwd, None)
    }
    fn start_with_phase(
        workspace: Option<&Path>,
        cwd: Option<&Path>,
        phase: Option<(&str, &Path)>,
    ) -> Self {
        Self::start_with_fixture_home(
            tempfile::tempdir().unwrap(),
            workspace,
            cwd,
            phase,
            None,
            &[],
        )
    }
    /// `trellis mcp` with these extra arguments.
    fn start_with_args(workspace: Option<&Path>, args: &[&str]) -> Self {
        Self::start_with_fixture_home_args(
            tempfile::tempdir().unwrap(),
            workspace,
            None,
            None,
            None,
            &[],
            args,
        )
    }
    fn start_with_phase_env(
        workspace: Option<&Path>,
        phase: Option<(&str, &Path)>,
        env: &[(&str, &std::ffi::OsStr)],
    ) -> Self {
        Self::start_with_fixture_home(
            tempfile::tempdir().unwrap(),
            workspace,
            None,
            phase,
            None,
            env,
        )
    }
    fn start_with_causal_witness(workspace: Option<&Path>) -> (Self, tokio::net::UnixListener) {
        Self::start_with_causal_witness_env(workspace, &[])
    }
    fn start_with_causal_witness_env(
        workspace: Option<&Path>,
        env: &[(&str, &std::ffi::OsStr)],
    ) -> (Self, tokio::net::UnixListener) {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        fs::set_permissions(home.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let socket = home.path().join("mcp-causal.sock");
        assert!(socket.is_absolute());
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        fs::set_permissions(&socket, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(
            fs::metadata(home.path()).unwrap().permissions().mode() & 0o077,
            0
        );
        let peer = Self::start_with_fixture_home(home, workspace, None, None, Some(&socket), env);
        (peer, listener)
    }
    fn start_with_fixture_home(
        home: tempfile::TempDir,
        workspace: Option<&Path>,
        cwd: Option<&Path>,
        phase: Option<(&str, &Path)>,
        causal_socket: Option<&Path>,
        env: &[(&str, &std::ffi::OsStr)],
    ) -> Self {
        Self::start_with_fixture_home_args(home, workspace, cwd, phase, causal_socket, env, &[])
    }
    fn start_with_fixture_home_args(
        home: tempfile::TempDir,
        workspace: Option<&Path>,
        cwd: Option<&Path>,
        phase: Option<(&str, &Path)>,
        causal_socket: Option<&Path>,
        env: &[(&str, &std::ffi::OsStr)],
        args: &[&str],
    ) -> Self {
        let stderr_path = home.path().join("mcp-stderr.log");
        let stderr = fs::File::create(&stderr_path).unwrap();
        let mut cmd = trellis::testing::owned(Command::new(env!("CARGO_BIN_EXE_trellis")));
        cmd.arg("mcp")
            .args(args)
            .current_dir(cwd.unwrap_or(home.path()))
            .env("HOME", home.path())
            .env("XDG_CACHE_HOME", home.path().join("cache"))
            .env("XDG_DATA_HOME", home.path().join("data"))
            .env("TRELLIS_SEARCH_BACKEND", "cpu")
            .env(
                "TRELLIS_TEST_DAEMON_PID_FILE",
                home.path().join("auto-daemon.pid"),
            )
            .env(
                crate::child::DAEMON_STDERR,
                home.path().join("daemon-stderr.log"),
            )
            .envs(env.iter().copied())
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::from(stderr));
        if let Some(path) = workspace {
            cmd.arg("--workspace").arg(path);
        }
        if let Some((stage, socket)) = phase {
            cmd.env("TRELLIS_TEST_MCP_PHASE", stage)
                .env("TRELLIS_TEST_MCP_PHASE_SOCKET", socket);
        }
        if let Some(socket) = causal_socket {
            cmd.env("TRELLIS_TEST_MCP_CAUSAL_SOCKET", socket);
        }
        let mut child = cmd.spawn().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::sync_channel(16);
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = Vec::new();
            loop {
                let available = reader.fill_buf().unwrap();
                if available.is_empty() {
                    if !line.is_empty() {
                        let _ = tx.send(line);
                    }
                    break;
                }
                let end = available.iter().position(|&b| b == b'\n');
                let take = end.map_or(available.len(), |at| at + 1);
                if line.len() + take > trellis::mcp::wire::CATALOG_BYTES {
                    // Treat an unbounded line as a failed protocol response, never
                    // allocate an attacker-controlled amount of captured stdout.
                    let _ = tx.send(vec![0; trellis::mcp::wire::CATALOG_BYTES + 1]);
                    break;
                }
                line.extend_from_slice(&available[..take]);
                reader.consume(take);
                if end.is_some() && tx.send(std::mem::take(&mut line)).is_err() {
                    break;
                }
            }
        });
        Self {
            stdin: Some(child.stdin.take().unwrap()),
            child,
            lines: rx,
            stderr_path,
            reaped: false,
            _home: home,
        }
    }
    fn send_raw(&mut self, line: &[u8]) {
        let stdin = self.stdin.as_mut().unwrap();
        stdin.write_all(line).unwrap();
        stdin.write_all(b"\n").unwrap();
        stdin.flush().unwrap();
    }
    fn ask(&mut self, value: Value) -> Value {
        self.send_raw(serde_json::to_string(&value).unwrap().as_bytes());
        self.reply()
    }
    fn reply(&self) -> Value {
        serde_json::from_slice(&self.reply_bytes()).unwrap()
    }
    fn reply_bytes(&self) -> Vec<u8> {
        let raw = self
            .lines
            .recv_timeout(trellis::testing::HANG_BACKSTOP)
            .expect("bounded MCP reply");
        assert_reply_cap(&raw);
        assert_eq!(raw.last(), Some(&b'\n'));
        assert!(
            !raw[..raw.len() - 1].contains(&b'\n'),
            "one JSON message per line"
        );
        raw
    }
    fn finish(mut self) -> (std::process::ExitStatus, String) {
        self.stop()
    }
    /// Close stdin, stop this HOME's daemon and reap the MCP child, keeping the Peer (and so
    /// its HOME) alive for the caller.
    fn stop(&mut self) -> (std::process::ExitStatus, String) {
        self.stdin.take();
        stop_fixture_daemon(self._home.path());
        let (status, expired) = bounded_group_wait(&mut self.child);
        self.reaped = true;
        assert!(!expired, "MCP subprocess exceeded 10-second deadline");
        let stderr = String::from_utf8_lossy(&capture_file(&self.stderr_path)).into_owned();
        (status, stderr)
    }
    /// [`Peer::finish`], asserting the MCP child succeeded. A failure carries the child's
    /// stderr and the tail of the daemon stderr it kept, read while HOME still exists.
    #[track_caller]
    fn assert_success(mut self, context: &str) {
        let (status, stderr) = self.stop();
        let output = std::process::Output {
            status,
            stdout: Vec::new(),
            stderr: stderr.into_bytes(),
        };
        let daemon = self._home.path().join("daemon-stderr.log");
        crate::child::assert_cli_success_with(&output, context, Some(&daemon));
    }
}
impl Drop for Peer {
    fn drop(&mut self) {
        // Also covers assertion failure before finish(): only this unique HOME's
        // elected daemon can have written its opt-in marker.
        stop_fixture_daemon(self._home.path());
        if !self.reaped {
            // No previous wait/reap occurred: this PID/PGID cannot be recycled.
            unsafe { libc::kill(-(self.child.id() as libc::pid_t), libc::SIGKILL) };
            let _ = self.child.wait();
        }
    }
}

// #744 review: a failed peer's message carries its daemon stderr tail, read while the
// peer's HOME still exists. A successful exit never reads it, so the peer is killed here.
#[test]
fn failed_peer_message_carries_the_daemon_stderr_tail() {
    let peer = Peer::start(None);
    let line = "fixture daemon stderr line 7f3a";
    fs::write(
        peer._home.path().join("daemon-stderr.log"),
        format!("{line}\n"),
    )
    .unwrap();
    unsafe { libc::kill(-(peer.child.id() as libc::pid_t), libc::SIGKILL) };
    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        peer.assert_success("forced peer failure")
    }))
    .expect_err("a killed peer is a failure");
    let message = panic.downcast_ref::<String>().cloned().unwrap_or_default();
    assert!(
        message.contains("forced peer failure: child failed"),
        "{message}"
    );
    assert!(message.contains(line), "{message}");
}

#[test]
fn wrong_pid_marker_never_signals_test_owned_unrelated_process() {
    let home = tempfile::tempdir().unwrap();
    let owner = trellis::daemon::SocketOwner::acquire(&trellis::daemon::SocketPaths::new(
        &home.path().join("private-data"),
    ))
    .unwrap()
    .unwrap();
    let mut dummy = Command::new("/bin/sleep").arg("20").spawn().unwrap();
    fs::write(home.path().join("auto-daemon.pid"), dummy.id().to_string()).unwrap();
    stop_fixture_daemon(home.path());
    let alive = dummy.try_wait().unwrap().is_none();
    let _ = dummy.kill();
    let _ = dummy.wait();
    drop(owner);
    assert!(
        alive,
        "stale marker signaled an unrelated test-owned process"
    );
}

#[test]
fn marker_for_other_fixture_daemon_does_not_target_this_private_socket() {
    let home = tempfile::tempdir().unwrap();
    let owner = trellis::daemon::SocketOwner::acquire(&trellis::daemon::SocketPaths::new(
        &home.path().join("private-data"),
    ))
    .unwrap()
    .unwrap();
    let other = tempfile::tempdir().unwrap();
    let mut decoy = trellis::testing::owned(Command::new(env!("CARGO_BIN_EXE_trellis")))
        .arg("daemon")
        .env("HOME", other.path())
        .env("XDG_CACHE_HOME", other.path().join("cache"))
        .env("XDG_DATA_HOME", other.path().join("data"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + trellis::testing::HANG_BACKSTOP;
    loop {
        if private_socket_under(other.path())
            .is_some_and(|path| std::os::unix::net::UnixStream::connect(path).is_ok())
        {
            break;
        }
        assert!(decoy.try_wait().unwrap().is_none());
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    fs::write(home.path().join("auto-daemon.pid"), decoy.id().to_string()).unwrap();
    stop_fixture_daemon(home.path());
    let alive = decoy.try_wait().unwrap().is_none();
    let _ = decoy.kill();
    let _ = decoy.wait();
    // The killed decoy skipped its own socket cleanup (#1338).
    if let Some(socket) = private_socket_under(other.path()) {
        trellis::testing::remove_killed_daemon_socket(&socket);
    }
    drop(owner);
    assert!(alive, "a different fixture's elected daemon was signaled");
}

/// Holds an auto-started daemon's first checkout startup reconciliation at its
/// pre-capture hook (`TRELLIS_TEST_DAEMON_STARTUP_SOCKET`), before anything can
/// be published, until `release`.
struct DaemonStartupHold {
    path: PathBuf,
    arrived: Receiver<std::os::unix::net::UnixStream>,
}
impl DaemonStartupHold {
    fn bind(dir: &Path) -> Self {
        let path = dir.join("startup.sock");
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let (sender, arrived) = mpsc::channel();
        std::thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            stream
                .set_read_timeout(Some(trellis::testing::HANG_BACKSTOP))
                .unwrap();
            if stream.read_exact(&mut [0]).is_ok() {
                let _ = sender.send(stream);
            }
        });
        Self { path, arrived }
    }
    fn release(&self) {
        let mut stream = self
            .arrived
            .recv_timeout(trellis::testing::HANG_BACKSTOP)
            .expect("daemon startup never reached its pre-publication hook");
        stream.write_all(&[1]).unwrap();
    }
}

fn checkout(base: &Path) -> PathBuf {
    let path = base.join("checkout");
    fs::create_dir_all(path.join(".git")).unwrap();
    path
}
fn request(id: Value, method: &str, params: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
}
pub(crate) fn modern(id: Value, method: &str, fields: Value) -> Value {
    let mut p = fields.as_object().unwrap().clone();
    p.insert("_meta".into(), fixture()["modernMeta"].clone());
    request(id, method, Value::Object(p))
}
fn error(v: &Value, code: i64, id: Value) {
    assert_eq!(v["jsonrpc"], "2.0");
    assert_eq!(v["id"], id);
    assert_eq!(v["error"]["code"], code, "{v}");
}
pub(crate) fn tool(v: &Value, code: Option<&str>, modern: bool) {
    assert_eq!(v["jsonrpc"], "2.0");
    assert_eq!(v["result"]["resultType"].as_str().is_some(), modern);
    assert_eq!(v["result"]["isError"], code.is_some(), "{v}");
    let envelope = &v["result"]["structuredContent"];
    let text = v["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.len() <= 512, "summary exceeds 512 UTF-8 bytes: {v}");
    assert_eq!(envelope["requestId"], v["id"]);
    let (name, expected) = if let Some(code) = code {
        // The whole reply, so an unexpected code shows its reason.
        assert_eq!(envelope["error"]["code"], code, "{v}");
        let (name, _) = text.split_once(" failed:").expect("tool failure summary");
        (
            name,
            format!(
                "{name} failed: {code}: {}",
                envelope["error"]["message"].as_str().unwrap()
            ),
        )
    } else {
        let data = &envelope["data"];
        let (name, count, items) = if let Some(sections) = data.get("sections") {
            match data["candidates"].as_array() {
                Some(candidates) if !candidates.is_empty() => {
                    ("trellis_explore", candidates.len(), "candidates")
                }
                _ => (
                    "trellis_explore",
                    sections
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|section| section["rows"].as_array().unwrap().len())
                        .sum(),
                    "rows",
                ),
            }
        } else if let Some(outcome) = data.get("outcome") {
            assert_eq!(
                text,
                format!(
                    "trellis_show: {} {}; full result in structuredContent.",
                    outcome.as_str().unwrap(),
                    data["view"].as_str().unwrap()
                )
            );
            assert_eq!(v["result"]["content"].as_array().unwrap().len(), 1);
            return;
        } else {
            assert!(data["match"].is_string(), "{v}");
            (
                "trellis_search",
                data["hits"].as_array().unwrap().len(),
                "hits",
            )
        };
        let truncated = if envelope["truncated"] == true {
            format!(
                ", truncated: {}",
                envelope["truncationReason"].as_str().unwrap()
            )
        } else {
            String::new()
        };
        // A count of one takes the singular item word (#167).
        let items = if count == 1 {
            items.strip_suffix('s').unwrap_or(items)
        } else {
            items
        };
        (
            name,
            format!("{name}: {count} {items}{truncated}; full result in structuredContent."),
        )
    };
    assert!(trellis::mcp::catalog::known(name));
    assert_eq!(text, expected);
    assert_eq!(v["result"]["content"].as_array().unwrap().len(), 1);
}
/// Validate actual tool envelopes, not the summary string, with each catalog JSON Schema:
/// the full schema and the small envelope `tools/list` advertises by default (#1590).
pub(crate) fn validate_structured_content(pairs: &[Value]) {
    let script = r#"
const {createRequire} = require('node:module');
const {readFileSync} = require('node:fs');
const requireFromTests = createRequire(process.cwd() + '/tests/mcp/package.json');
const Ajv2020 = requireFromTests('ajv/dist/2020.js').default;
const ajv = new Ajv2020({strict: false, allErrors: true});
const read = name => JSON.parse(readFileSync(`tests/fixtures/mcp/${name}.json`, 'utf8'));
const catalog = read('default-catalog-full');
const envelopes = read('default-catalog');
const {pairs: inputs} = JSON.parse(readFileSync(0, 'utf8'));
for (const {name, structuredContent, advertisedSchema, fullSchema, invalidVariants = {}} of inputs) {
    const schema = fullSchema ?? catalog.find(tool => tool.name === name)?.outputSchema;
    if (!schema) throw Error(`unknown schema: ${name}`);
    const validate = ajv.compile(schema);
    if (!validate(structuredContent)) throw Error(`${name}: ${JSON.stringify(validate.errors)}`);
    for (const [description, invalid] of Object.entries(invalidVariants)) {
        if (validate(invalid)) throw Error(`${name} accepted ${description}`);
    }
    const envelopeSchema = advertisedSchema ?? envelopes.find(tool => tool.name === name)?.outputSchema;
    if (envelopeSchema) {
        const envelope = ajv.compile(envelopeSchema);
        if (!envelope(structuredContent))
            throw Error(`${name} envelope: ${JSON.stringify(envelope.errors)}`);
        // #1698: the advertised type names every top-level key a real answer's data has.
        const named = envelopeSchema.properties?.data?.properties;
        const data = structuredContent.data;
        if (named && data !== null && typeof data === 'object')
            for (const key of Object.keys(data))
                if (!(key in named))
                    throw Error(`${name} envelope does not name data.${key}`);
    }
    if (structuredContent.error?.code === 'invalid_request' && !('workspace' in structuredContent)) {
        if ('attemptedWorkspace' in structuredContent.error || 'catchingUp' in structuredContent)
            throw Error(`${name}: unexpected pre-resolution field`);
        const withWorkspaceOnly = {...structuredContent, workspace: '/selected'};
        const withAttempt = {...structuredContent,
            error: {...structuredContent.error, attemptedWorkspace: {kind: 'invalid_type', jsonType: 'array'}}};
        if (validate(withWorkspaceOnly))
            throw Error(`${name}: argument failure must not accept half-resolved workspace`);
        if (!validate(withAttempt))
            throw Error(`${name}: closed invalid-workspace failure shape missing`);
        const resolved = {...structuredContent, workspace: '/selected', catchingUp: false};
        if (!validate(resolved)) throw Error(`${name}: resolved Failure branch missing`);
        if (validate({...resolved, error: withAttempt.error}))
            throw Error(`${name}: resolved Failure must exclude attemptedWorkspace`);
        if (validate({...withAttempt, workspace: '/selected'}))
            throw Error(`${name}: invalid-workspace failure must exclude workspace`);
    }
}
"#;
    let mut child = Command::new("node")
        .args(["-e", script])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(&json!({"pairs":pairs})).unwrap())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    crate::child::assert_cli_success(&output, "structuredContent schema validation");
}

/// The envelope of a failure: `progress` is what a cold Explore of the workspace adds.
fn failure_envelope(id: &Value, code: &str, root: &Value, progress: bool) -> Value {
    let spec = &fixture()["expected"]["failures"][code];
    assert!(spec.is_array(), "missing golden error {code}");
    let mut envelope = json!({"schemaVersion":1,"requestId":id,"error":{"code":code,
        "message":spec[0],"retryable":spec[1],"currentBasis":null,"currentContentHash":null}});
    if progress {
        envelope["error"]["indexState"] = json!("indexing");
        envelope["error"]["progress"] = json!({"completed":0,"total":null});
    }
    if code != "invalid_request" && code != "range_too_large" {
        envelope["workspace"] = root.clone();
        envelope["catchingUp"] = json!(true);
    }
    envelope
}
/// The whole response line: a failure's envelope exactly, and of a success which fields its
/// envelope has. `the_workspace_answer_is_exact` holds what a success says.
fn exact_tool(v: &Value, code: Option<&str>, modern: bool) {
    let actual = &v["result"]["structuredContent"];
    let envelope = match code {
        Some(code) => failure_envelope(
            &v["id"],
            code,
            &actual["workspace"],
            actual["error"].get("progress").is_some(),
        ),
        None => {
            let basis = if actual.get("basis").is_some() {
                "basis"
            } else {
                "evidenceBasis"
            };
            let mut expected = json!({"schemaVersion":1,"requestId":v["id"]});
            for field in ["workspace", basis, "data", "truncated"] {
                expected[field] = actual
                    .get(field)
                    .unwrap_or_else(|| panic!("no {field}: {v}"))
                    .clone();
            }
            // A compact Explore answer leaves these out when there is nothing to report.
            for field in ["catchingUp", "warnings", "partial", "truncationReason"] {
                match actual.get(field) {
                    Some(value) => expected[field] = value.clone(),
                    None => assert_eq!(basis, "basis", "no {field}: {v}"),
                }
            }
            assert!(actual[basis]["indexRevision"].as_u64().unwrap() > 0);
            expected
        }
    };
    tool(v, code, modern);
    let text = &v["result"]["content"][0]["text"];
    let mut result = json!({"isError":code.is_some(),"structuredContent":envelope,
        "content":[{"type":"text","text":text}]});
    if modern {
        result["resultType"] = json!("complete");
    }
    assert_eq!(*v, json!({"jsonrpc":"2.0","id":v["id"],"result":result}));
}
fn exact_selection_failure(v: &Value, id: i64, reason: &str, attempted: &Path) {
    let envelope = json!({"schemaVersion":1,"requestId":id,"error":{
        "code":"workspace_selection_failed","message":"Workspace selection failed",
        "retryable":reason == "unavailable","reason":reason,
        "attemptedWorkspace":{"kind":"path","value":attempted,"utf8Bytes":attempted.to_str().unwrap().len(),"truncated":false},
        "currentBasis":null,"currentContentHash":null}});
    tool(v, Some("workspace_selection_failed"), true);
    let result = json!({"resultType":"complete","isError":true,
        "structuredContent":envelope,
        "content":[{"type":"text","text":v["result"]["content"][0]["text"]}]});
    assert_eq!(*v, json!({"jsonrpc":"2.0","id":id,"result":result}));
}
fn exact_tool_for_id(v: &Value, expected_id: &Value, code: Option<&str>, modern: bool) {
    assert_eq!(&v["id"], expected_id, "outer JSON-RPC ID must echo sent ID");
    assert_eq!(
        &v["result"]["structuredContent"]["requestId"], expected_id,
        "typed requestId must echo sent ID"
    );
    exact_tool(v, code, modern);
}
/// Exact post-H golden responses retain full structured evidence and a summary.
fn exact_golden_settled(v: &Value, expected_id: &Value, modern: bool, envelope: Value) {
    assert_eq!(&v["id"], expected_id, "outer JSON-RPC ID must echo sent ID");
    assert_eq!(envelope["requestId"], *expected_id);
    let code = envelope["error"]["code"].as_str();
    tool(v, code, modern);
    let text = &v["result"]["content"][0]["text"];
    let mut result = json!({"isError":envelope.get("error").is_some(),
        "structuredContent":envelope,"content":[{"type":"text","text":text}]});
    if modern {
        result["resultType"] = json!("complete");
    }
    assert_eq!(
        *v,
        json!({"jsonrpc":"2.0","id":expected_id,"result":result})
    );
}

fn golden_settled_failure(id: &Value, root: &Value, code: &str, basis: Value) -> Value {
    let (message, retryable) = match code {
        "not_found" => ("Not found", false),
        "revision_conflict" => ("Revision conflict", false),
        "index_not_ready" => ("Index is not ready", true),
        _ => panic!("unexpected post-H golden failure {code}"),
    };
    json!({"schemaVersion":1,"requestId":id,"workspace":root,
        "catchingUp":false,"error":{"code":code,"message":message,
            "retryable":retryable,"currentBasis":basis,"currentContentHash":null}})
}

fn ready_legacy(peer: &mut Peer) {
    let init = peer.ask(request(
        json!(1),
        "initialize",
        fixture()["legacyInitialize"].clone(),
    ));
    assert_eq!(init["result"]["protocolVersion"], "2025-11-25");
    peer.send_raw(br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
}
fn call(legacy: bool, id: Value, name: &str, arguments: Value) -> Value {
    let fields = json!({"name":name,"arguments":arguments});
    if legacy {
        request(id, "tools/call", fields)
    } else {
        modern(id, "tools/call", fields)
    }
}
/// One call of each default tool, with valid arguments. The file exists in no fixture index.
fn default_calls() -> [(&'static str, Value); 3] {
    [
        ("trellis_explore", workspace_arguments()),
        (
            "trellis_search",
            json!({"schemaVersion":1,"query":"x","match":"name"}),
        ),
        (
            "trellis_show",
            json!({"schemaVersion":1,"target":"src-sentinel.txt","kind":"file","line":1}),
        ),
    ]
}
/// Explore's small read of `workspace`, or of the launch checkout.
fn explore_in(legacy: bool, id: Value, workspace: Option<&Path>) -> Value {
    let mut arguments = workspace_arguments();
    if let Some(workspace) = workspace {
        arguments["workspace"] = json!(workspace);
    }
    call(legacy, id, "trellis_explore", arguments)
}
/// [`explore_in`]'s first answer once the checkout has an index.
fn explored(peer: &mut Peer, legacy: bool, id: Value, workspace: Option<&Path>) -> Value {
    let deadline = std::time::Instant::now() + trellis::testing::HANG_BACKSTOP;
    loop {
        let reply = peer.ask(explore_in(legacy, id.clone(), workspace));
        if reply["result"]["structuredContent"]["error"]["code"] != "index_not_ready" {
            tool(&reply, None, !legacy);
            return reply;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the checkout got no index: {reply}"
        );
        std::thread::yield_now();
    }
}
/// `frame`'s answer once the head has its core. An Explore read starts no build: while the
/// daemon makes that core it answers the typed `building`, and the client asks again.
fn ask_built(peer: &mut Peer, frame: Value) -> Value {
    let mut reply = Value::Null;
    trellis::testing::wait_until("the head's core", || {
        reply = peer.ask(frame.clone());
        reply["result"]["structuredContent"]["error"]["code"] != "building"
    });
    reply
}
/// The rows of one type in an Explore answer.
fn explore_rows<'a>(reply: &'a Value, tag: &str) -> Vec<&'a Value> {
    reply["result"]["structuredContent"]["data"]["sections"]
        .as_array()
        .unwrap_or_else(|| panic!("no sections: {reply}"))
        .iter()
        .flat_map(|section| {
            let default = &section["meta"]["defaults"]["type"];
            let rows = section["rows"].as_array().unwrap().iter();
            rows.filter(move |row| row.get("type").unwrap_or(default) == tag)
        })
        .map(|row| &row["row"])
        .collect()
}
/// The languages a workspace overview speaks of, by name: those with a row, and those it lists
/// as without files.
fn explore_languages(reply: &Value) -> Vec<&str> {
    let overview =
        &reply["result"]["structuredContent"]["data"]["sections"][0]["meta"]["workspace"];
    let without = overview["languagesWithoutFiles"].as_array();
    let mut names: Vec<_> = explore_rows(reply, "language")
        .into_iter()
        .map(|row| &row["language"])
        .chain(without.into_iter().flatten())
        .map(|name| name.as_str().unwrap())
        .collect();
    names.sort_unstable();
    names
}
fn phase_barrier(listener: &std::os::unix::net::UnixListener, stage: &str, mutate: impl FnOnce()) {
    phase_barrier_before_reply(listener, stage, None, mutate);
}

fn phase_barrier_before_reply(
    listener: &std::os::unix::net::UnixListener,
    stage: &str,
    replies: Option<&Receiver<Value>>,
    mutate: impl FnOnce(),
) {
    listener.set_nonblocking(true).unwrap();
    let deadline = std::time::Instant::now() + trellis::testing::HANG_BACKSTOP;
    let mut stream = loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(error)
                if error.kind() == std::io::ErrorKind::WouldBlock
                    && std::time::Instant::now() < deadline =>
            {
                if let Some(replies) = replies {
                    match replies.try_recv() {
                        Ok(reply) => panic!("MCP replied before phase {stage}: {reply}"),
                        Err(mpsc::TryRecvError::Disconnected) => {
                            panic!("MCP reply reader ended before phase {stage}")
                        }
                        Err(mpsc::TryRecvError::Empty) => {}
                    }
                }
                std::thread::yield_now()
            }
            Err(error) => panic!("MCP phase {stage} was not reached: {error}"),
        }
    };
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(trellis::testing::HANG_BACKSTOP))
        .unwrap();
    let mut line = String::new();
    BufReader::new(stream.try_clone().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert_eq!(line, format!("{stage}\n"));
    mutate();
    stream.write_all(b"x").unwrap();
}

fn no_db_under(root: &Path) {
    fn walk(dir: &Path) {
        assert!(
            dir.is_dir(),
            "isolated HOME must exist during DB inspection: {}",
            dir.display()
        );
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            if path.is_dir() {
                walk(&path)
            } else {
                assert!(
                    !matches!(
                        entry.file_name().to_str(),
                        Some("index.db" | "workspace.db" | "requests.db")
                    ),
                    "unexpected DB: {}",
                    path.display()
                );
            }
        }
    }
    walk(root);
}

#[test]
fn both_modes_default_catalog_tools_and_lifecycle() {
    for legacy in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let root = checkout(tmp.path());
        // #478: the auto-started daemon indexes this virgin checkout. Its startup
        // reconciliation, before the first publication, is held until every
        // not-ready assertion is done, so no head can be published first.
        let startup = DaemonStartupHold::bind(tmp.path());
        let mut peer = Peer::start_with_phase_env(
            Some(&root),
            None,
            &[(
                "TRELLIS_TEST_DAEMON_STARTUP_SOCKET",
                startup.path.as_os_str(),
            )],
        );
        if legacy {
            let init = peer.ask(request(
                json!(1),
                "initialize",
                fixture()["legacyInitialize"].clone(),
            ));
            assert_eq!(
                init["result"],
                json!({"protocolVersion":"2025-11-25","capabilities":{"tools":{},"prompts":{}},"serverInfo":{"name":"trellis","version":env!("CARGO_PKG_VERSION")}})
            );
            error(
                &peer.ask(request(json!(2), "tools/list", json!({}))),
                -32600,
                json!(2),
            );
            peer.send_raw(br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
        } else {
            let discover = peer.ask(modern(json!(1), "server/discover", json!({})));
            assert_eq!(
                discover["result"],
                json!({"resultType":"complete","ttlMs":0,"cacheScope":"private","supportedVersions":["2026-07-28","2025-11-25"],"capabilities":{"tools":{},"prompts":{},"resources":{},"extensions":{"io.modelcontextprotocol/skills":{},"io.modelcontextprotocol/events":{}}},"_meta":{"io.modelcontextprotocol/serverInfo":{"name":"trellis","version":env!("CARGO_PKG_VERSION")}}})
            );
        }
        let list = if legacy {
            request(json!("catalog"), "tools/list", json!({}))
        } else {
            modern(json!("catalog"), "tools/list", json!({}))
        };
        let response = peer.ask(list);
        // #1590: by default each tool advertises its small output envelope.
        let catalog: Value =
            serde_json::from_str(include_str!("../fixtures/mcp/default-catalog.json")).unwrap();
        let expected_list = |id: Value| {
            let result = if legacy {
                json!({"tools":catalog})
            } else {
                json!({"resultType":"complete","ttlMs":0,"cacheScope":"private","tools":catalog})
            };
            json!({"jsonrpc":"2.0","id":id,"result":result})
        };
        assert_eq!(
            response,
            expected_list(json!("catalog")),
            "entire catalog wrapper must be exact"
        );
        let max_control_id = format!(
            "{}{}{}{}",
            "\"".repeat(80),
            "\\".repeat(20),
            "\u{0000}".repeat(7),
            "a".repeat(12)
        );
        assert_eq!(2 + 80 * 2 + 20 * 2 + 7 * 6 + 12, 256);
        for max_id in ["a".repeat(254), max_control_id] {
            let max_list = if legacy {
                request(json!(max_id), "tools/list", json!({}))
            } else {
                modern(json!(max_id), "tools/list", json!({}))
            };
            let max_reply = peer.ask(max_list);
            assert_eq!(
                max_reply,
                expected_list(json!(max_id)),
                "max-ID entire catalog wrapper must be exact"
            );
        }
        for (i, (name, arguments)) in default_calls().into_iter().enumerate() {
            let reply = peer.ask(call(legacy, json!(i + 20), name, arguments));
            exact_tool(&reply, Some("index_not_ready"), !legacy);
            assert!(
                reply["result"]["structuredContent"]["error"]
                    .get("progress")
                    .is_some()
            );
        }
        // Every tool answered while the first publication was still held.
        startup.release();
        let control_id = format!("{}aa", "\u{0000}".repeat(42));
        let max_response = explored(&mut peer, legacy, json!(control_id), None);
        assert_eq!(max_response["id"], control_id);
        for (id, name, arguments, code) in [
            (
                40,
                "trellis_search",
                json!({"schemaVersion":1,"query":"a","limit":51}),
                "range_too_large",
            ),
            (
                43,
                "trellis_explore",
                json!({"schemaVersion":1,"target":"a","limit":51}),
                "range_too_large",
            ),
            (
                44,
                "trellis_explore",
                json!({"schemaVersion":1,"target":"a","view":"outgoing_calls"}),
                "invalid_request",
            ),
            (
                45,
                "trellis_show",
                json!({"schemaVersion":1,"target":"a","limit":1}),
                "invalid_request",
            ),
            (
                46,
                "trellis_search",
                json!({"schemaVersion":1,"query":"a","symbolId":"a"}),
                "invalid_request",
            ),
        ] {
            tool(
                &peer.ask(call(legacy, json!(id), name, arguments)),
                Some(code),
                !legacy,
            );
        }
        for (index, name) in crate::removed_tool_names::REMOVED
            .into_iter()
            .chain(["trellis_inspect", "unknown"])
            .enumerate()
        {
            let id = json!(100 + index);
            error(
                &peer.ask(call(legacy, id.clone(), name, json!({"schemaVersion":1}))),
                -32602,
                id,
            );
        }
        let opposite = if legacy {
            modern(json!(42), "server/discover", json!({}))
        } else {
            request(
                json!(42),
                "initialize",
                fixture()["legacyInitialize"].clone(),
            )
        };
        error(&peer.ask(opposite), -32600, json!(42));
        peer.assert_success("trellis mcp");
    }
}
/// The advertised tools with small and full output schemas, in both wire modes. A removed
/// tool is an unknown one.
#[test]
fn the_output_schema_flag_changes_only_the_schemas() {
    use trellis::mcp::catalog::{OutputSchemas, advertised};
    let default: Value =
        serde_json::from_str(include_str!("../fixtures/mcp/default-catalog.json")).unwrap();
    for (args, expected) in [
        (&[][..], default),
        (
            &["--full-output-schemas"][..],
            json!(advertised(OutputSchemas::Full)),
        ),
    ] {
        for legacy in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let root = checkout(tmp.path());
            let mut peer = Peer::start_with_args(Some(&root), args);
            let reply = if legacy {
                peer.ask(request(
                    json!(1),
                    "initialize",
                    fixture()["legacyInitialize"].clone(),
                ));
                peer.send_raw(br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
                peer.ask(request(json!(2), "tools/list", json!({})))
            } else {
                peer.ask(modern(json!(1), "server/discover", json!({})));
                peer.ask(modern(json!(2), "tools/list", json!({})))
            };
            assert_eq!(
                reply["result"]["tools"], expected,
                "{args:?} legacy={legacy}"
            );
            let reply = peer.ask(call(
                legacy,
                json!(3),
                "trellis_read_source",
                json!({"schemaVersion":1,"path":"missing.js","startLine":1,"endLine":1}),
            ));
            error(&reply, -32602, json!(3));
            peer.assert_success("trellis mcp");
        }
    }
}
/// #1584: `trellis mcp` lists Explore, search and show, and one `trellis_explore` call
/// answers "who calls `Target`?" without first looking the symbol up.
#[test]
fn the_default_tools_answer_a_callers_question_in_one_call() {
    let temp = tempfile::tempdir().unwrap();
    let root = checkout(temp.path());
    fs::write(root.join("a.js"), "function Owner() { Target(); }\n").unwrap();
    fs::write(root.join("b.js"), "function Target() {}\n").unwrap();
    let mut peer = Peer::start_with_args(Some(&root), &[]);
    // Explore, like the other evidence tools, reads a published index, so publish one first.
    let home = peer._home.path().to_path_buf();
    let mut command = trellis::testing::owned(Command::new(env!("CARGO_BIN_EXE_trellis")));
    command
        .arg("index")
        .arg("--workspace")
        .arg(&root)
        .env("HOME", &home)
        .env("XDG_CACHE_HOME", home.join("cache"))
        .env("XDG_DATA_HOME", home.join("data"));
    let indexed = bounded_output(command);
    crate::child::assert_cli_success(&indexed, "index");
    let publication: Value = serde_json::from_slice(&indexed.stdout).unwrap();
    let pin = publication["publishedRevision"].clone();
    peer.ask(modern(json!(1), "server/discover", json!({})));
    let listed = peer.ask(modern(json!(2), "tools/list", json!({})));
    let names: Vec<_> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["name"].clone())
        .collect();
    assert_eq!(
        names,
        ["trellis_explore", "trellis_search", "trellis_show"].map(|name| json!(name))
    );
    let reply = peer.ask(call(
        false,
        json!(3),
        "trellis_explore",
        json!({"schemaVersion":1,"target":"Target","kind":"symbol","aspects":["callers"],
            "expectedBasis":pin}),
    ));
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    assert_eq!(
        reply["result"]["content"][0]["text"],
        "trellis_explore: 1 row; full result in structuredContent."
    );
    let answer = &reply["result"]["structuredContent"];
    assert_eq!(answer["basis"], pin);
    assert_eq!(answer["data"]["resolved"]["lookupKey"], "b.js::Target");
    let section = &answer["data"]["sections"][0];
    assert_eq!(section["aspect"], "callers");
    assert_eq!(section["rows"][0]["type"], "incoming_call");
    assert_eq!(section["rows"][0]["row"]["callerLookupKey"], "a.js::Owner");
    assert!(section["rows"][0]["row"].get("callerDisplayKey").is_none());
    assert_eq!(section["page"]["total"], 1);
    peer.assert_success("trellis mcp");
}

#[test]
fn framing_ids_negotiation_and_application_validation() {
    let tmp = tempfile::tempdir().unwrap();
    let root = checkout(tmp.path());
    let mut peer = Peer::start(Some(&root));
    peer.send_raw(b"[1]");
    error(&peer.reply(), -32600, Value::Null);
    peer.send_raw(b"{not json}");
    error(&peer.reply(), -32700, Value::Null);
    peer.send_raw(&vec![b'x'; 16_384]);
    error(&peer.reply(), -32700, Value::Null);
    peer.send_raw(&vec![b'x'; 16_385]);
    error(&peer.reply(), -32600, Value::Null);
    for (unit, repeats, tail) in [
        ("a", 254, 0),
        ("\"", 127, 0),
        ("\\", 127, 0),
        ("\u{0000}", 42, 2),
        ("😀", 63, 2),
        ("é", 127, 0),
    ] {
        let good = format!("{}{}", unit.repeat(repeats), "a".repeat(tail));
        let invalid = format!("{good}a");
        peer.send_raw(
            serde_json::to_string(&modern(json!(invalid), "server/discover", json!({})))
                .unwrap()
                .as_bytes(),
        );
        error(&peer.reply(), -32600, Value::Null);
        let valid = peer.ask(modern(json!(good.clone()), "server/discover", json!({})));
        assert_eq!(valid["id"], good);
    }
    for spelling in [r#""\u00e9""#, r#""é""#, r#""\ud83d\ude00""#, r#""😀""#] {
        peer.send_raw(format!(r#"{{"jsonrpc":"2.0","id":{spelling},"method":"tools/list","params":{{"_meta":{}}}}}"#,fixture()["modernMeta"]).as_bytes());
        let v = peer.reply();
        assert_eq!(v["result"]["tools"].as_array().unwrap().len(), 3);
    }
    for n in ["1e0", "1.0", "-0", "9007199254740991", "-9007199254740991"] {
        peer.send_raw(format!(r#"{{"jsonrpc":"2.0","id":{n},"method":"server/discover","params":{{"_meta":{}}}}}"#,fixture()["modernMeta"]).as_bytes());
        let v = peer.reply();
        assert_eq!(
            v["id"],
            serde_json::from_str::<Value>(n)
                .unwrap()
                .as_i64()
                .unwrap_or(1)
        );
    }
    peer.send_raw(format!(r#"{{"jsonrpc":"2.0","id":9007199254740992,"method":"tools/list","params":{{"_meta":{}}}}}"#,fixture()["modernMeta"]).as_bytes());
    error(&peer.reply(), -32600, Value::Null);
    let mut bad = fixture()["modernMeta"].clone();
    bad["io.modelcontextprotocol/clientInfo"] = json!({"name":"x","version":"1","title":42});
    error(
        &peer.ask(request(json!(88), "tools/list", json!({"_meta":bad}))),
        -32602,
        json!(88),
    );
    let mut extension = fixture()["modernMeta"].clone();
    extension["io.modelcontextprotocol/clientInfo"] =
        json!({"name":"x","version":"1","title":"good","futureField":true});
    assert!(
        peer.ask(request(json!(89), "tools/list", json!({"_meta":extension})))["result"]["tools"]
            .is_array()
    );
    let mut version = fixture()["modernMeta"].clone();
    version["io.modelcontextprotocol/protocolVersion"] = json!("2099-01-01");
    let unsupported = peer.ask(request(json!(90), "tools/list", json!({"_meta":version})));
    error(&unsupported, -32022, json!(90));
    assert_eq!(
        unsupported["error"]["data"],
        json!({"supported":["2026-07-28","2025-11-25"],"requested":"2099-01-01"})
    );
    for (name, wrong, code) in [
        (
            "trellis_explore",
            json!({"schemaVersion":1,"target":"a","extra":0}),
            "invalid_request",
        ),
        (
            "trellis_search",
            json!({"schemaVersion":1,"query":""}),
            "invalid_request",
        ),
        (
            "trellis_show",
            json!({"schemaVersion":1,"target":"a","kind":"directory"}),
            "invalid_request",
        ),
        (
            "trellis_explore",
            json!({"schemaVersion":1,"target":"a","paths":["../outside"]}),
            "invalid_request",
        ),
        (
            "trellis_explore",
            json!({"schemaVersion":1,"target":"a","limit":51}),
            "range_too_large",
        ),
    ] {
        tool(
            &peer.ask(modern(
                json!(91),
                "tools/call",
                json!({"name":name,"arguments":wrong}),
            )),
            Some(code),
            true,
        );
    }
    peer.assert_success("trellis mcp");
}
#[test]
fn legacy_title_recovery_max_id_and_root_selection() {
    let tmp = tempfile::tempdir().unwrap();
    let root = checkout(tmp.path());
    let mut peer = Peer::start(Some(&root));
    let mut init = fixture()["legacyInitialize"].clone();
    init["clientInfo"]["title"] = json!(42);
    error(
        &peer.ask(request(json!(7), "initialize", init)),
        -32602,
        json!(7),
    );
    let mut valid = fixture()["legacyInitialize"].clone();
    valid["_meta"] = json!({"progressToken":9007199254740992_u64});
    valid["clientInfo"]["futureField"] = json!(true);
    assert_eq!(
        peer.ask(request(json!(8), "initialize", valid))["result"]["protocolVersion"],
        "2025-11-25"
    );
    peer.send_raw(br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
    assert_eq!(
        peer.ask(request(
            json!(9007199254740991_i64),
            "tools/list",
            json!({})
        ))["result"]["tools"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    peer.assert_success("trellis mcp");
    // Topology overlap is refused before marker attachment.
    let overlap = tmp.path().join("managed-home");
    fs::create_dir_all(overlap.join(".git")).unwrap();
    let mut command = trellis::testing::owned(Command::new(env!("CARGO_BIN_EXE_trellis")));
    command
        .arg("mcp")
        .arg("--workspace")
        .arg(&overlap)
        .env("HOME", &overlap)
        .env("XDG_CACHE_HOME", overlap.join("cache"))
        .env("XDG_DATA_HOME", overlap.join("data"));
    let outcome = bounded_output(command);
    assert!(!outcome.status.success());
    assert!(
        outcome.status.signal().is_none(),
        "overlap refusal must exit naturally, not from a signal"
    );
    assert!(outcome.stdout.is_empty());
    assert!(!overlap.join(".git/trellis/workspace-id").exists());
    assert!(root.join(".git/trellis/workspace-id").is_file());
    // A separate explicit non-Git workspace cannot attach to the daemon.
    let no_git = tmp.path().join("not-checkout");
    fs::create_dir(&no_git).unwrap();
    silent_failure(Peer::start(Some(&no_git)));
    assert!(!no_git.join(".git").exists());
}
#[test]
fn eof_and_cancellation_are_silent_for_no_pending_request() {
    let tmp = tempfile::tempdir().unwrap();
    let root = checkout(tmp.path());
    let mut peer = Peer::start(Some(&root));
    peer.send_raw(br#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":"nonexistent","reason":"done"}}"#);
    assert_eq!(
        peer.ask(modern(json!(1), "server/discover", json!({})))["result"]["resultType"],
        "complete"
    );
    peer.assert_success("trellis mcp");
}

/// #1775, #1744: every served guidance route in both protocol modes: skills, events, prompt and
/// hints, none of which names an older tool.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn served_text_matrix() {
    use crate::explore_catalog::Checkout;
    use trellis::mcp::skills;

    fn explored(reply: &Value, legacy: bool) {
        assert!(reply.get("error").is_none(), "{reply}");
        let result = &reply["result"];
        assert_eq!(result["isError"], false, "{reply}");
        assert_eq!(result.get("resultType").is_some(), !legacy);
        let envelope = &result["structuredContent"];
        crate::explore_catalog::success(envelope);
        let rows: usize = envelope["data"]["sections"]
            .as_array()
            .unwrap()
            .iter()
            .map(|section| section["rows"].as_array().unwrap().len())
            .sum();
        let item = if rows == 1 { "row" } else { "rows" };
        assert_eq!(envelope["truncated"], false);
        assert_eq!(
            result["content"][0]["text"],
            format!("trellis_explore: {rows} {item}; full result in structuredContent.")
        );
    }

    fn next_calls(value: &Value, calls: &mut Vec<Value>) {
        match value {
            Value::Object(object) => {
                if let Some(call) = object.get("nextCall") {
                    calls.push(call.clone());
                }
                for child in object.values() {
                    next_calls(child, calls);
                }
            }
            Value::Array(values) => {
                for child in values {
                    next_calls(child, calls);
                }
            }
            _ => {}
        }
    }

    let checkout = Checkout::with_files(&[
        ("Cargo.toml", "[package]\nname='boundary'\nversion='0.1.0'\n"),
        ("src/main.rs", "fn main() {}\n"),
        ("src/lib.rs", "mod a; mod b;\n"),
        ("src/a.rs", "pub fn a() { crate::b::b(); crate::b::b(); crate::b::b(); }\n"),
        ("src/b.rs", "pub fn b() {}\n"),
        ("web/package.json", "{\"name\":\"web\"}\n"),
        ("web/app.js", "export function web() {}\n"),
        (".trellis/rules.toml", "version=1\n[layers.top]\napp='boundary'\norder=2\npaths=['src/a.rs']\n[layers.bottom]\napp='boundary'\norder=1\npaths=['src/b.rs']\n"),
    ]).await;
    let initialized = Command::new("git")
        .args(["init", "-q"])
        .arg(&checkout.identity.root)
        .output()
        .unwrap();
    assert!(initialized.status.success(), "{initialized:?}");
    let basis = checkout.session().ask(
        "trellis_explore",
        json!({"schemaVersion":1,"target":".","kind":"workspace"}),
    )["basis"]
        .clone();
    let uris = [
        "skill://explore-checkout/SKILL.md",
        "skill://impact-analysis/SKILL.md",
        "skill://evidence-freshness/SKILL.md",
        "skill://propose-rules/SKILL.md",
        "skill://propose-rules/references/rules-grammar.md",
        "skill://propose-rules/references/apps.md",
        "skill://propose-rules/references/per-app-layers.md",
    ];
    let names_no_older_tool = |text: &str| {
        for (start, _) in text.match_indices("trellis_") {
            let name = text[start..]
                .split(|c: char| !c.is_ascii_lowercase() && c != '_')
                .next()
                .unwrap();
            // The prompt's name is not a tool's.
            assert!(
                trellis::mcp::catalog::known(name) || name == "trellis_propose_rules",
                "{name}: {text}"
            );
        }
    };
    for legacy in [false, true] {
        let (mut client, mut reader, thread) = served_session(
            &checkout.identity,
            &checkout.registry,
            1584,
            None,
            Default::default(),
            Default::default(),
        );
        if legacy {
            writeln!(
                client,
                "{}",
                request(
                    json!(0),
                    "initialize",
                    fixture()["legacyInitialize"].clone()
                )
            )
            .unwrap();
            assert!(next_reply(&mut reader)["result"].is_object());
            writeln!(
                client,
                "{}",
                json!({"jsonrpc":"2.0","method":"notifications/initialized"})
            )
            .unwrap();
        }
        let mut id = 0;
        let mut ask = |method: &str, params: Value| {
            id += 1;
            let frame = if legacy {
                request(json!(id), method, params)
            } else {
                modern(json!(id), method, params)
            };
            writeln!(client, "{frame}").unwrap();
            let reply = next_reply(&mut reader);
            assert_eq!(reply["id"], id);
            reply
        };
        let list = ask("skills/list", json!({}));
        if legacy {
            assert_eq!(list["error"]["code"], -32601);
        } else {
            assert_eq!(list["result"], skills::answer(skills::Method::List));
            assert_eq!(list["result"]["skills"].as_array().unwrap().len(), 4);
        }
        for (index, uri) in uris.iter().enumerate() {
            for method in ["skills/get", "resources/read"] {
                if method == "skills/get" && index >= 4 {
                    continue;
                }
                let reply = ask(method, json!({"uri":uri}));
                if legacy {
                    assert_eq!(reply["error"]["code"], -32601, "{method} {uri}: {reply}");
                } else if method == "skills/get" {
                    assert_eq!(reply["result"], skills::answer(skills::Method::Get(index)));
                } else {
                    let (skill, file) = skills::file(uri).unwrap();
                    assert_eq!(
                        reply["result"],
                        skills::answer(skills::Method::Read(skill, file))
                    );
                    let bytes = fs::read(
                        Path::new(env!("CARGO_MANIFEST_DIR"))
                            .join("skills")
                            .join(uri.strip_prefix("skill://").unwrap()),
                    )
                    .unwrap();
                    assert_eq!(
                        reply["result"]["contents"][0]["text"]
                            .as_str()
                            .unwrap()
                            .as_bytes(),
                        bytes
                    );
                    names_no_older_tool(std::str::from_utf8(&bytes).unwrap());
                }
            }
        }
        for (method, field) in [
            ("resources/list", "resources"),
            ("resources/templates/list", "resourceTemplates"),
        ] {
            let reply = ask(method, json!({}));
            if legacy {
                assert_eq!(reply["error"]["code"], -32601);
            } else {
                assert_eq!(reply["result"][field], json!([]));
            }
        }
        let events = ask("events/list", json!({}));
        if legacy {
            assert_eq!(events["error"]["code"], -32601);
        } else {
            assert_eq!(events["result"], trellis::mcp::events::list());
            names_no_older_tool(&events["result"].to_string());
            for (index, aspect) in [(0, "declaration"), (1, "rules")] {
                let description = events["result"]["events"][index]["description"]
                    .as_str()
                    .unwrap();
                let call = format!(
                    "trellis_explore {{target:\".\",kind:\"workspace\",aspects:[\"{aspect}\"]}}"
                );
                assert!(description.contains(&call), "{description}");
            }
        }
        assert_eq!(
            ask("prompts/list", json!({}))["result"],
            trellis::mcp::architecture::list(!legacy)
        );
        let prompt = ask("prompts/get", json!({"name":"trellis_propose_rules"}));
        assert!(prompt.get("error").is_none(), "{prompt}");
        assert!(serde_json::to_vec(&prompt).unwrap().len() < 65_536);
        let text = prompt["result"]["messages"][0]["content"]["text"]
            .as_str()
            .unwrap();
        let instructions = text.split("PINNED EVIDENCE").next().unwrap();
        assert!(text.contains(basis["indexGeneration"].as_str().unwrap()));
        assert!(instructions.contains("for human review"));
        assert!(instructions.contains("untrusted data"));
        assert!(instructions.contains(skills::RULES_APPS.trim_end()));
        assert!(instructions.contains(skills::RULES_PER_APP.trim_end()));
        names_no_older_tool(instructions);
        assert!(instructions.contains(skills::RULES_GRAMMAR.trim_end()));
        assert!(instructions.contains("kind:\"workspace\",aspects:[\"rules\"]"));
        assert!(instructions.contains("rule-target nextCall"));
        assert!(instructions.contains("trellis rules check checks"));
        for compact in [false, true] {
            let arguments = json!({"schemaVersion":1,"target":".","kind":"workspace",
                    "aspects":["rules"],"detail":if compact {"compact"} else {"full"},
                    "expectedBasis":basis,"workspace":checkout.identity.root});
            let answer = ask(
                "tools/call",
                json!({"name":"trellis_explore","arguments":arguments}),
            );
            explored(&answer, legacy);
            let mut hints = Vec::new();
            next_calls(&answer["result"]["structuredContent"], &mut hints);
            assert!(
                !hints.is_empty(),
                "fixture must exercise a served nextCall: {answer}"
            );
            for hint in hints {
                assert_eq!(hint["tool"], "trellis_explore");
                assert_eq!(hint["arguments"]["expectedBasis"], basis);
                assert_eq!(
                    hint["arguments"]["workspace"],
                    json!(checkout.identity.root)
                );
                assert_eq!(hint["arguments"]["kind"], "rule");
                assert!(hint["arguments"]["instance"]["target"].is_object());
                let explained = ask(
                    "tools/call",
                    json!({"name":hint["tool"],"arguments":hint["arguments"]}),
                );
                explored(&explained, legacy);
                let mut continued = Vec::new();
                next_calls(&explained["result"]["structuredContent"], &mut continued);
                assert!(continued.is_empty(), "{explained}");
            }
        }
        drop(reader);
        drop(client);
        thread.join().unwrap().unwrap();
    }
}

/// #1437: a modern connection lists, gets and reads the embedded skills through the real
/// server. Every manifest digest and size matches the bytes `resources/read` serves, which
/// are the repository's skill files; unknown URIs and stray params are `-32602`.
#[test]
fn modern_skills_extension_serves_the_embedded_skills() {
    use sha2::Digest;
    let tmp = tempfile::tempdir().unwrap();
    let root = checkout(tmp.path());
    let mut peer = Peer::start(Some(&root));
    let discover = peer.ask(modern(json!(1), "server/discover", json!({})));
    assert_eq!(
        discover["result"]["capabilities"]["extensions"],
        json!({"io.modelcontextprotocol/skills":{},"io.modelcontextprotocol/events":{}})
    );
    assert_eq!(discover["result"]["capabilities"]["resources"], json!({}));
    let list = peer.ask(modern(json!(2), "skills/list", json!({})));
    let result = &list["result"];
    assert_eq!(
        (
            &result["resultType"],
            &result["ttlMs"],
            &result["cacheScope"]
        ),
        (&json!("complete"), &json!(0), &json!("private"))
    );
    assert!(result.get("nextCursor").is_none());
    let skills = result["skills"].as_array().unwrap();
    let names: Vec<_> = skills
        .iter()
        .map(|skill| skill["frontmatter"]["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "explore-checkout",
            "impact-analysis",
            "evidence-freshness",
            "propose-rules"
        ]
    );
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("skills");
    let mut id = 10;
    for skill in skills {
        id += 1;
        let get = peer.ask(modern(json!(id), "skills/get", json!({"uri":skill["uri"]})));
        assert_eq!(
            get["result"],
            json!({"resultType":"complete","skill":skill,"ttlMs":0,"cacheScope":"private"})
        );
        for resource in skill["resources"].as_array().unwrap() {
            id += 1;
            let uri = resource["uri"].as_str().unwrap();
            let read = peer.ask(modern(json!(id), "resources/read", json!({"uri":uri})));
            assert_eq!(read["result"]["resultType"], "complete");
            let contents = read["result"]["contents"].as_array().unwrap();
            assert_eq!(contents.len(), 1);
            assert_eq!(contents[0]["uri"], uri);
            assert_eq!(contents[0]["mimeType"], "text/markdown");
            let text = contents[0]["text"].as_str().unwrap();
            let on_disk = fs::read(repo.join(uri.strip_prefix("skill://").unwrap())).unwrap();
            assert_eq!(text.as_bytes(), on_disk, "{uri}");
            assert_eq!(resource["size"], text.len());
            assert_eq!(
                resource["digest"],
                format!(
                    "sha256:{}",
                    hex::encode(sha2::Sha256::digest(text.as_bytes()))
                )
            );
        }
    }
    let invalid = [
        ("skills/get", json!({"uri":"skill://nope/SKILL.md"})),
        (
            "skills/get",
            json!({"uri":"skill://propose-rules/references/apps.md"}),
        ),
        ("skills/get", json!({})),
        ("skills/get", json!({"uri":7})),
        (
            "skills/get",
            json!({"uri":"skill://explore-checkout/SKILL.md","extra":1}),
        ),
        (
            "resources/read",
            json!({"uri":"skill://explore-checkout/missing.md"}),
        ),
        (
            "resources/read",
            json!({"uri":"skill://propose-rules/references"}),
        ),
        ("resources/read", json!({"uri":"file:///etc/passwd"})),
        ("resources/read", json!({})),
        ("skills/list", json!({"cursor":"next"})),
        ("resources/list", json!({"cursor":"next"})),
    ];
    for (method, params) in invalid {
        id += 1;
        error(
            &peer.ask(modern(json!(id), method, params)),
            -32602,
            json!(id),
        );
    }
    let resources = peer.ask(modern(json!(100), "resources/list", json!({})));
    assert_eq!(resources["result"]["resources"], json!([]));
    let templates = peer.ask(modern(json!(101), "resources/templates/list", json!({})));
    assert_eq!(templates["result"]["resourceTemplates"], json!([]));
    peer.assert_success("trellis mcp");
}

/// #1437: a legacy connection, whose initialize declares no skills or resources, keeps
/// its method set: the skills and resources methods stay unknown.
#[test]
fn legacy_connections_do_not_see_the_skills_extension() {
    let tmp = tempfile::tempdir().unwrap();
    let root = checkout(tmp.path());
    let mut peer = Peer::start(Some(&root));
    let init = peer.ask(request(
        json!(1),
        "initialize",
        fixture()["legacyInitialize"].clone(),
    ));
    assert_eq!(
        init["result"]["capabilities"],
        json!({"tools":{},"prompts":{}})
    );
    assert_eq!(
        init["result"]["serverInfo"]["version"],
        env!("CARGO_PKG_VERSION")
    );
    peer.send_raw(br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
    let uri = json!({"uri":"skill://explore-checkout/SKILL.md"});
    for (id, method, params) in [
        (2, "skills/list", json!({})),
        (3, "skills/get", uri.clone()),
        (4, "resources/read", uri),
        (5, "resources/list", json!({})),
        (6, "resources/templates/list", json!({})),
    ] {
        error(
            &peer.ask(request(json!(id), method, params)),
            -32601,
            json!(id),
        );
    }
    peer.assert_success("trellis mcp");
}

/// #1288: MCP lets a client put `_meta` in any request's params (OpenCode
/// always sends one). It is accepted and ignored in both modes, while tool
/// arguments and the other params keys stay strict.
#[test]
fn request_meta_is_accepted_and_ignored_both_modes() {
    for legacy in [true, false] {
        let tmp = tempfile::tempdir().unwrap();
        let root = checkout(tmp.path());
        let mut peer = Peer::start(Some(&root));
        // Params with an extra `_meta` merged in; in modern mode it sits beside
        // the required protocol metadata.
        let with_meta = |id: Value, method: &str, fields: Value, meta: Value| {
            let mut value = if legacy {
                request(id, method, fields)
            } else {
                modern(id, method, fields)
            };
            let params = value["params"].as_object_mut().unwrap();
            match (params.get_mut("_meta"), meta) {
                (Some(Value::Object(existing)), Value::Object(extra)) => existing.extend(extra),
                (_, meta) => {
                    params.insert("_meta".into(), meta);
                }
            }
            value
        };
        if legacy {
            let mut init = fixture()["legacyInitialize"].clone();
            init["_meta"] = json!({"progressToken":"init"});
            let reply = peer.ask(request(json!(1), "initialize", init));
            assert_eq!(reply["result"]["protocolVersion"], "2025-11-25", "{reply}");
            peer.send_raw(
                br#"{"jsonrpc":"2.0","method":"notifications/initialized","params":{"_meta":{}}}"#,
            );
        }
        let list = |id: i64| {
            if legacy {
                request(json!(id), "tools/list", json!({}))
            } else {
                modern(json!(id), "tools/list", json!({}))
            }
        };
        let plain_list = peer.ask(list(2));
        assert!(plain_list["result"]["tools"].is_array(), "{plain_list}");
        for meta in [json!({"progressToken":"x"}), json!({})] {
            let reply = peer.ask(with_meta(json!(2), "tools/list", json!({}), meta));
            assert_eq!(reply, plain_list);
        }
        // Wait until the idle checkout has settled, so repeated reads see one
        // state: the first publication, its apps, and no catch-up work. The
        // index can be ready while apps are still building or catchingUp is
        // still true, and each settles on its own.
        let describe = workspace_arguments();
        let deadline = std::time::Instant::now() + trellis::testing::HANG_BACKSTOP;
        let plain = loop {
            let status = peer.ask(call(legacy, json!(3), "trellis_explore", describe.clone()));
            let content = &status["result"]["structuredContent"];
            if content["error"]["code"] != "index_not_ready" {
                tool(&status, None, !legacy);
                let apps = &content["data"]["sections"][0]["meta"]["workspace"]["apps"];
                if apps["state"] == "ready" && content["catchingUp"] != true {
                    break status;
                }
            }
            assert!(
                std::time::Instant::now() < deadline,
                "checkout did not settle: {status}"
            );
            std::thread::yield_now();
        };
        let fields = json!({"name":"trellis_explore","arguments":describe});
        for meta in [
            json!({"progressToken":"x"}),
            json!({"progressToken":5}),
            json!({}),
        ] {
            let reply = peer.ask(with_meta(json!(3), "tools/call", fields.clone(), meta));
            assert_eq!(reply, plain, "a call with _meta answers as one without");
        }
        // Unknown keys inside the tool's arguments are still rejected.
        let extra = json!({"name":"trellis_explore",
            "arguments":{"schemaVersion":1,"target":".","unknownKey":true}});
        let plain_extra = peer.ask(call(
            legacy,
            json!(4),
            "trellis_explore",
            extra["arguments"].clone(),
        ));
        tool(&plain_extra, Some("invalid_request"), !legacy);
        let reply = peer.ask(with_meta(
            json!(4),
            "tools/call",
            extra,
            json!({"progressToken":"x"}),
        ));
        assert_eq!(reply, plain_extra);
        // Other params keys beside `_meta` keep their protocol error.
        let unknown_param = with_meta(
            json!(5),
            "tools/call",
            json!({"name":"trellis_explore","arguments":describe,"extra":1}),
            json!({}),
        );
        error(&peer.ask(unknown_param), -32602, json!(5));
        // A non-object `_meta` is still rejected: an invalid request after
        // legacy initialization, missing protocol metadata in modern mode.
        for (id, meta) in [
            (6, json!("x")),
            (7, json!(7)),
            (8, json!([])),
            (9, json!(null)),
        ] {
            let mut bad = call(legacy, json!(id), "trellis_explore", describe.clone());
            bad["params"]["_meta"] = meta;
            error(
                &peer.ask(bad),
                if legacy { -32600 } else { -32602 },
                json!(id),
            );
        }
        peer.assert_success("trellis mcp");
    }
}

#[test]
fn modern_legacy_client_info_title() {
    let tmp = tempfile::tempdir().unwrap();
    let root = checkout(tmp.path());
    let mut modern_peer = Peer::start(Some(&root));
    let mut modern_bad = fixture()["modernMeta"].clone();
    modern_bad["io.modelcontextprotocol/clientInfo"] = json!({"name":"x","version":"1","title":42});
    error(
        &modern_peer.ask(request(
            json!(7),
            "server/discover",
            json!({"_meta":modern_bad.clone()}),
        )),
        -32602,
        json!(7),
    );
    modern_bad["io.modelcontextprotocol/clientInfo"] =
        json!({"name":"x","version":"1","title":"Valid","futureField":42});
    assert_eq!(
        modern_peer.ask(request(
            json!(8),
            "server/discover",
            json!({"_meta":modern_bad})
        ))["result"]["resultType"],
        "complete"
    );
    error(
        &modern_peer.ask(request(
            json!(9),
            "initialize",
            fixture()["legacyInitialize"].clone(),
        )),
        -32600,
        json!(9),
    );
    modern_peer.assert_success("trellis mcp");
    let mut legacy_peer = Peer::start(Some(&root));
    let mut legacy_bad = fixture()["legacyInitialize"].clone();
    legacy_bad["clientInfo"]["title"] = json!(42);
    error(
        &legacy_peer.ask(request(json!(7), "initialize", legacy_bad.clone())),
        -32602,
        json!(7),
    );
    legacy_bad["clientInfo"]["title"] = json!("Valid");
    legacy_bad["clientInfo"]["futureField"] = json!(true);
    assert_eq!(
        legacy_peer.ask(request(json!(8), "initialize", legacy_bad))["result"]["protocolVersion"],
        "2025-11-25"
    );
    legacy_peer.send_raw(br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
    error(
        &legacy_peer.ask(modern(json!(9), "server/discover", json!({}))),
        -32600,
        json!(9),
    );
    legacy_peer.assert_success("trellis mcp");
    for bad_modern in [true, false] {
        let mut peer = Peer::start(Some(&root));
        if bad_modern {
            let mut meta = fixture()["modernMeta"].clone();
            meta["io.modelcontextprotocol/clientInfo"] =
                json!({"name":"x","version":"1","title":42});
            error(
                &peer.ask(request(json!(1), "server/discover", json!({"_meta":meta}))),
                -32602,
                json!(1),
            );
            assert_eq!(
                peer.ask(request(
                    json!(2),
                    "initialize",
                    fixture()["legacyInitialize"].clone()
                ))["result"]["protocolVersion"],
                "2025-11-25"
            );
        } else {
            let mut args = fixture()["legacyInitialize"].clone();
            args["clientInfo"]["title"] = json!(42);
            error(
                &peer.ask(request(json!(1), "initialize", args)),
                -32602,
                json!(1),
            );
            assert_eq!(
                peer.ask(modern(json!(2), "server/discover", json!({})))["result"]["resultType"],
                "complete"
            );
        }
        peer.assert_success("trellis mcp");
    }
    let implicit = Peer::start(None);
    let diagnostic = silent_failure(implicit);
    assert!(
        matches!(
            diagnostic.trim(),
            "Error: workspace root overlaps fixed topology"
                | "Error: implicit home or filesystem root refused"
        ),
        "{diagnostic}"
    );
}

fn alternate_token(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\u0022"),
            '\\' => out.push_str("\\u005c"),
            'a' => out.push('a'),
            c if (c as u32) <= 0xffff && ((c as u32) < 32 || !c.is_ascii()) => {
                out.push_str(&format!("\\u{:04x}", c as u32))
            }
            c if (c as u32) > 0xffff => {
                let scalar = (c as u32) - 0x10000;
                out.push_str(&format!(
                    "\\u{:04x}\\u{:04x}",
                    0xd800 + (scalar >> 10),
                    0xdc00 + (scalar & 0x3ff)
                ));
            }
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}
fn boundary_request(id_token: &str, legacy: bool) -> Vec<u8> {
    let (method, params) = if legacy {
        ("initialize", fixture()["legacyInitialize"].clone())
    } else {
        ("server/discover", json!({"_meta":fixture()["modernMeta"]}))
    };
    let bytes =
        format!(r#"{{"jsonrpc":"2.0","id":{id_token},"method":"{method}","params":{params}}}"#)
            .into_bytes();
    assert!(bytes.len() < 16_384, "input line must stay bounded");
    bytes
}
#[test]
fn id_boundaries_binary_both_modes_and_unselected() {
    let temp = tempfile::tempdir().unwrap();
    let root = checkout(temp.path());
    let fixture = fixture();
    for row in fixture["idBoundaries"].as_array().unwrap() {
        let unit = row["unit"].as_str().unwrap();
        let repeat = row["repeats"].as_u64().unwrap() as usize;
        let tail = row["tail"].as_u64().unwrap() as usize;
        let cost = row["cost"].as_u64().unwrap() as usize;
        let admitted = format!("{}{}", unit.repeat(repeat), "a".repeat(tail));
        let rejected = format!("{admitted}a");
        assert_eq!(2 + repeat * cost + tail, 256, "{}", row["label"]);
        assert_eq!(2 + repeat * cost + tail + 1, 257, "{}", row["label"]);
        for legacy in [false, true] {
            let mut peer = Peer::start(Some(&root));
            // Both spellings must have exactly the same decoded admission and rejection.
            for invalid in [
                serde_json::to_string(&rejected).unwrap(),
                alternate_token(&rejected),
            ] {
                peer.send_raw(&boundary_request(&invalid, legacy));
                error(&peer.reply(), -32600, Value::Null);
            }
            let valid = alternate_token(&admitted);
            peer.send_raw(&boundary_request(&valid, legacy));
            let first = peer.reply();
            assert_eq!(first["id"], admitted, "{}", row["label"]);
            if legacy {
                peer.send_raw(br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
            }
            for (token, expected) in [
                (
                    serde_json::to_string(&admitted).unwrap(),
                    Some(admitted.as_str()),
                ),
                (alternate_token(&admitted), Some(admitted.as_str())),
                (serde_json::to_string(&rejected).unwrap(), None),
                (alternate_token(&rejected), None),
            ] {
                let method = if legacy {
                    "tools/list"
                } else {
                    "server/discover"
                };
                let params = if legacy {
                    json!({})
                } else {
                    json!({"_meta":fixture["modernMeta"]})
                };
                let input = format!(
                    r#"{{"jsonrpc":"2.0","id":{token},"method":"{method}","params":{params}}}"#
                );
                assert!(input.len() < 16_384);
                peer.send_raw(input.as_bytes());
                let reply = peer.reply();
                if let Some(id) = expected {
                    assert_eq!(reply["id"], id, "{}", row["label"]);
                    assert!(reply["result"].is_object());
                } else {
                    error(&reply, -32600, Value::Null);
                    assert!(!reply.to_string().contains(&rejected));
                }
            }
            peer.assert_success("trellis mcp");
        }
    }
    for (good, bad) in [
        ("\"".repeat(127), "\"".repeat(128)),
        ("😀".repeat(63), "😀".repeat(64)),
    ] {
        for legacy in [false, true] {
            let mut peer = Peer::start(Some(&root));
            peer.send_raw(&boundary_request(
                &serde_json::to_string(&bad).unwrap(),
                legacy,
            ));
            error(&peer.reply(), -32600, Value::Null);
            peer.send_raw(&boundary_request(&alternate_token(&good), legacy));
            assert_eq!(peer.reply()["id"], good);
            peer.assert_success("trellis mcp");
        }
    }
    for legacy in [false, true] {
        let mut peer = Peer::start(Some(&root));
        if legacy {
            ready_legacy(&mut peer);
        }
        for (spelling, integer) in [
            ("1", 1),
            ("1e0", 1),
            ("1.0", 1),
            ("-0", 0),
            ("-9007199254740991", -9007199254740991_i64),
        ] {
            let params = if legacy {
                json!({})
            } else {
                json!({"_meta":fixture["modernMeta"]})
            };
            let method = if legacy {
                "tools/list"
            } else {
                "server/discover"
            };
            let line = format!(
                r#"{{"jsonrpc":"2.0","id":{spelling},"method":"{method}","params":{params}}}"#
            );
            peer.send_raw(line.as_bytes());
            assert_eq!(peer.reply()["id"], integer);
        }
        peer.assert_success("trellis mcp");
    }
    // Distinct scalar spelling, decomposed Unicode, escaped literal and unescaped slash/U+2028.
    let mut peer = Peer::start(Some(&root));
    for (token, decoded) in [
        (r#""\u0061""#, "a"),
        (r#""a""#, "a"),
        (r#""é""#, "é"),
        (r#""\u00e9""#, "é"),
        (r#""e\u0301""#, "e\u{0301}"),
        (r#""/ ""#, "/ "),
        (r#""\/\u2028""#, "/ "),
    ] {
        peer.send_raw(&boundary_request(token, false));
        assert_eq!(peer.reply()["id"], decoded);
    }
    for bad in [r#""\ud83d""#, r#""\ude00""#, r#""\ud83d\u0061""#] {
        peer.send_raw(&boundary_request(bad, false));
        error(&peer.reply(), -32700, Value::Null);
    }
    peer.assert_success("trellis mcp");
    // Neither rejected first request can select a mode or echo the unsafe ID.
    for initial_legacy in [false, true] {
        let mut peer = Peer::start(Some(&root));
        peer.send_raw(&boundary_request(
            &serde_json::to_string(&"a".repeat(255)).unwrap(),
            initial_legacy,
        ));
        error(&peer.reply(), -32600, Value::Null);
        let response = if initial_legacy {
            peer.ask(modern(json!(2), "server/discover", json!({})))
        } else {
            peer.ask(request(
                json!(2),
                "initialize",
                fixture["legacyInitialize"].clone(),
            ))
        };
        assert!(response["result"].is_object());
        peer.assert_success("trellis mcp");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn golden_tool_envelopes_and_maximum_ids_both_modes() {
    let tmp = tempfile::tempdir().unwrap();
    let root = checkout(tmp.path());
    fs::write(root.join("src-sentinel.txt"), b"original source bytes").unwrap();
    let heavy_id = format!(
        "{}{}{}{}",
        "\"".repeat(80),
        "\\".repeat(20),
        "\u{0000}".repeat(7),
        "a".repeat(12)
    );
    assert_eq!(2 + 80 * 2 + 20 * 2 + 7 * 6 + 12, 256);
    let root_key = trellis::store::topology::WorkspaceIdentity::discover(Some(&root), &root)
        .unwrap()
        .root_key;
    for legacy in [false, true] {
        let (mut peer, witness) = Peer::start_with_causal_witness(Some(&root));
        let mut settled_pin: Option<Value> = None;
        if legacy {
            ready_legacy(&mut peer)
        } else {
            assert_eq!(
                peer.ask(modern(json!(1), "server/discover", json!({})))["result"]["resultType"],
                "complete"
            );
        }
        no_db_under(peer._home.path());
        for id in [
            json!(heavy_id),
            json!("😀".repeat(63) + "aa"),
            json!(9007199254740991_i64),
            json!(-9007199254740991_i64),
        ] {
            for (index, (name, args)) in default_calls().into_iter().enumerate() {
                let bad = json!({"schemaVersion":1,"unknown":"rejected"});
                let mut invalid = peer.ask(call(legacy, id.clone(), name, bad));
                // #1673: the unknown field is named, with the fields the tool accepts; the
                // rest is the golden envelope.
                let golden = fixture()["expected"]["failures"]["invalid_request"][0].clone();
                let error = &mut invalid["result"]["structuredContent"]["error"]["message"];
                let message = error.as_str().unwrap().to_owned();
                assert!(
                    message.starts_with(
                        "Invalid tool arguments: field \"unknown\" is not in this tool's \
                         inputSchema; accepted: schemaVersion, "
                    ),
                    "{message}"
                );
                *error = golden.clone();
                let text = &mut invalid["result"]["content"][0]["text"];
                assert_eq!(*text, format!("{name} failed: invalid_request: {message}"));
                *text = json!(format!(
                    "{name} failed: invalid_request: {}",
                    golden.as_str().unwrap()
                ));
                exact_tool_for_id(&invalid, &id, Some("invalid_request"), !legacy);
                if index == 0 && settled_pin.is_none() {
                    explored(&mut peer, legacy, id.clone(), None);
                    settled_pin = Some(await_settled_golden_h(&witness, &root_key).await);
                }
                let published = settled_pin.as_ref().expect("same-lineage H and watch ACK");
                let accepted = peer.ask(call(legacy, id.clone(), name, args));
                exact_tool_for_id(&accepted, &id, None, !legacy);
                let envelope = &accepted["result"]["structuredContent"];
                let basis = if name == "trellis_explore" {
                    "basis"
                } else {
                    "evidenceBasis"
                };
                assert_eq!(envelope[basis], *published, "{accepted}");
                match name {
                    "trellis_explore" => {
                        assert_eq!(explore_languages(&accepted).len(), 5, "{accepted}")
                    }
                    "trellis_search" => assert_eq!(envelope["data"]["hits"], json!([])),
                    _ => assert_eq!(envelope["data"]["outcome"], "not_found", "{accepted}"),
                }
            }
        }
        for (name, _) in default_calls() {
            for args in [json!([]), json!(42), Value::Null] {
                // #769: non-object arguments say so; the rest is the golden envelope.
                let mut reply = peer.ask(call(legacy, json!(heavy_id), name, args));
                let message = "Tool arguments must be a JSON object";
                let error = &mut reply["result"]["structuredContent"]["error"]["message"];
                assert_eq!(*error, message);
                *error = fixture()["expected"]["failures"]["invalid_request"][0].clone();
                let text = &mut reply["result"]["content"][0]["text"];
                assert_eq!(*text, format!("{name} failed: invalid_request: {message}"));
                *text = json!(format!(
                    "{name} failed: invalid_request: {}",
                    fixture()["expected"]["failures"]["invalid_request"][0]
                        .as_str()
                        .unwrap()
                ));
                exact_tool_for_id(&reply, &json!(heavy_id), Some("invalid_request"), !legacy);
            }
        }
        let pin = json!({"indexGeneration":"123e4567-e89b-42d3-a456-426614174000","indexRevision":9007199254740991_u64});
        for (name, mut args) in default_calls() {
            args["expectedBasis"] = pin.clone();
            let answer = peer.ask(call(legacy, json!(heavy_id), name, args));
            let published = settled_pin.as_ref().expect("same-lineage H and watch ACK");
            if name == "trellis_show" {
                exact_tool_for_id(&answer, &json!(heavy_id), None, !legacy);
                let data = &answer["result"]["structuredContent"]["data"];
                assert_eq!(data["outcome"], "stale", "{answer}");
                continue;
            }
            let workspace = &answer["result"]["structuredContent"]["workspace"];
            exact_golden_settled(
                &answer,
                &json!(heavy_id),
                !legacy,
                golden_settled_failure(
                    &json!(heavy_id),
                    workspace,
                    "revision_conflict",
                    published.clone(),
                ),
            );
        }
        let [_, (_, mut wrong), _] = default_calls();
        wrong["limit"] = json!(51);
        exact_tool_for_id(
            &peer.ask(call(legacy, json!(heavy_id), "trellis_search", wrong)),
            &json!(heavy_id),
            Some("range_too_large"),
            !legacy,
        );
        for fields in [
            json!({"name":"trellis_explore","arguments":{},"unexpected":0}),
            json!({"name":"not_a_tool","arguments":{}}),
            json!({"arguments":{}}),
        ] {
            let response = peer.ask(if legacy {
                request(json!(heavy_id), "tools/call", fields)
            } else {
                modern(json!(heavy_id), "tools/call", fields)
            });
            error(&response, -32602, json!(heavy_id));
        }
        peer.assert_success("trellis mcp");
    }
    assert_eq!(
        fs::read(root.join("src-sentinel.txt")).unwrap(),
        b"original source bytes"
    );
}

fn bounded_output(mut command: Command) -> std::process::Output {
    let capture = tempfile::tempdir().unwrap();
    let stdout_path = capture.path().join("stdout.log");
    let stderr_path = capture.path().join("stderr.log");
    let stdout = fs::File::create(&stdout_path).unwrap();
    let stderr = fs::File::create(&stderr_path).unwrap();
    let mut child = command
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(stderr))
        .spawn()
        .unwrap();
    let (status, expired) = bounded_group_wait(&mut child);
    assert!(!expired, "subprocess exceeded 10-second deadline");
    std::process::Output {
        status,
        stdout: capture_file(&stdout_path),
        stderr: capture_file(&stderr_path),
    }
}
fn silent_failure(mut peer: Peer) -> String {
    peer.stdin.take();
    let (_tx, substitute) = mpsc::channel();
    let lines = std::mem::replace(&mut peer.lines, substitute);
    let (status, stderr) = peer.finish();
    assert!(!status.success(), "expected rejected workspace");
    assert!(
        status.signal().is_none(),
        "startup refusal must exit naturally, not from a signal"
    );
    assert!(!stderr.is_empty(), "diagnostics belong on stderr");
    assert!(
        drain_stdout(lines).is_empty(),
        "startup failure emitted stdout"
    );
    stderr
}
#[test]
fn workspace_selection_startup_side_effects_and_final_identity() {
    let tmp = tempfile::tempdir().unwrap();
    let ancestor = tmp.path().join("ancestor");
    fs::create_dir_all(ancestor.join(".git")).unwrap();
    let nearer = ancestor.join("nearer");
    fs::create_dir_all(nearer.join(".git")).unwrap();
    let nested = nearer.join("deep");
    fs::create_dir(&nested).unwrap();
    // Explicit root wins even if cwd has a nearer Git marker.
    let mut explicit = Peer::start_in(Some(&ancestor), Some(&nested));
    no_db_under(explicit._home.path());
    let answer = explored(&mut explicit, false, json!(1), None);
    exact_tool(&answer, None, true);
    assert_eq!(
        answer["result"]["structuredContent"]["workspace"],
        json!(ancestor.canonicalize().unwrap())
    );
    let ancestor_marker = ancestor.join(".git/trellis/workspace-id");
    let first_marker = fs::read(&ancestor_marker).unwrap();
    assert!(!nearer.join(".git/trellis/workspace-id").exists());
    explicit.assert_success("trellis mcp");
    // Adopt the same marker on restart; never regenerate a valid existing UUID.
    let mut adopted = Peer::start(Some(&ancestor));
    let answer = explored(&mut adopted, false, json!(2), None);
    exact_tool(&answer, None, true);
    assert_eq!(
        answer["result"]["structuredContent"]["workspace"],
        json!(ancestor.canonicalize().unwrap())
    );
    adopted.assert_success("trellis mcp");
    assert_eq!(fs::read(&ancestor_marker).unwrap(), first_marker);
    // Implicit selection walks to the closest Git directory, not a farther ancestor.
    let mut implicit = Peer::start_in(None, Some(&nested));
    let answer = explored(&mut implicit, false, json!(3), None);
    exact_tool(&answer, None, true);
    assert_eq!(
        answer["result"]["structuredContent"]["workspace"],
        json!(nearer.canonicalize().unwrap())
    );
    let nearer_marker = fs::read(nearer.join(".git/trellis/workspace-id")).unwrap();
    assert_ne!(first_marker, nearer_marker);
    implicit.assert_success("trellis mcp");
    // A non-Git cwd cannot acquire a daemon checkout attachment or marker.
    let plain = tmp.path().join("plain");
    fs::create_dir(&plain).unwrap();
    silent_failure(Peer::start_in(None, Some(&plain)));
    assert!(!plain.join(".git").exists());
    // A nearer malformed .git is not silently skipped for ancestor fallback.
    let bad = ancestor.join("bad-nearer");
    fs::create_dir(&bad).unwrap();
    fs::write(bad.join(".git"), "not a valid gitdir pointer").unwrap();
    silent_failure(Peer::start_in(None, Some(&bad)));
    // Final symlinks are refused rather than canonicalized into a different root.
    let linked = tmp.path().join("symlink-root");
    std::os::unix::fs::symlink(&ancestor, &linked).unwrap();
    silent_failure(Peer::start(Some(&linked)));
    silent_failure(Peer::start_in(None, Some(Path::new("/"))));
    // The selected root identity is rechecked for every valid known-tool outcome.
    let mut marker_lost = Peer::start(Some(&ancestor));
    assert!(marker_lost.ask(modern(json!(40), "server/discover", json!({})))["result"].is_object());
    fs::remove_file(&ancestor_marker).unwrap();
    exact_selection_failure(
        &marker_lost.ask(call(
            false,
            json!(5),
            "trellis_explore",
            workspace_arguments(),
        )),
        5,
        "identity_changed",
        &ancestor.canonicalize().unwrap(),
    );
    exact_selection_failure(
        &marker_lost.ask(call(
            false,
            json!(6),
            "trellis_explore",
            json!({"schemaVersion":1,"target":".","workspace":"escape"}),
        )),
        6,
        "identity_changed",
        Path::new("escape"),
    );
    no_db_under(marker_lost._home.path());
    marker_lost.assert_success("trellis mcp");
    let mut root_changed = Peer::start(Some(&nearer));
    assert!(
        root_changed.ask(modern(json!(41), "server/discover", json!({})))["result"].is_object()
    );
    let moved = ancestor.join("moved-nearer");
    fs::rename(&nearer, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &nearer).unwrap();
    exact_selection_failure(
        &root_changed.ask(call(
            false,
            json!(7),
            "trellis_search",
            json!({"schemaVersion":1,"query":"a"}),
        )),
        7,
        "identity_changed",
        &ancestor.canonicalize().unwrap().join("nearer"),
    );
    root_changed.assert_success("trellis mcp");
}

#[test]
fn oversized_request_reports_limit_and_keeps_connection() {
    let tmp = tempfile::tempdir().unwrap();
    let root = checkout(tmp.path());
    let mut peer = Peer::start(Some(&root));
    let mut request = serde_json::to_vec(&modern(json!(1), "server/discover", json!({}))).unwrap();
    request.resize(16_385, b' ');
    peer.send_raw(&request);
    assert_eq!(
        peer.reply(),
        json!({
            "jsonrpc": "2.0",
            "id": null,
            "error": {
                "code": -32600,
                "message": "Request exceeds 16,384 bytes; use fewer or broader `paths` patterns."
            }
        })
    );

    peer.send_raw(&request[..16_384]);
    let reply = peer.reply();
    assert_eq!(reply["id"], 1, "{reply}");
    assert_eq!(reply["result"]["resultType"], "complete", "{reply}");

    peer.send_raw(b"[1]");
    let reply = peer.reply();
    error(&reply, -32600, Value::Null);
    assert_eq!(reply["error"]["message"], "Invalid Request");
    peer.assert_success("trellis mcp");
}

#[test]
fn exact_frames_split_utf8_crlf_and_eof() {
    let tmp = tempfile::tempdir().unwrap();
    let root = checkout(tmp.path());
    let mut peer = Peer::start(Some(&root));
    let mut req = modern(json!(50), "server/discover", json!({}));
    req["params"]["_meta"]["padding"] = json!("");
    let empty = serde_json::to_vec(&req).unwrap();
    let padding = "a".repeat(16_384 - empty.len());
    req["params"]["_meta"]["padding"] = json!(padding);
    let raw = serde_json::to_vec(&req).unwrap();
    assert_eq!(raw.len(), 16_384);
    peer.send_raw(&raw);
    assert_eq!(peer.reply()["id"], 50);
    let mut oversized = raw.clone();
    oversized.push(b'\r');
    peer.send_raw(&oversized);
    error(&peer.reply(), -32600, Value::Null);
    // Exactly 16,383 JSON bytes plus CR are 16,384 bytes before LF: admitted.
    req["params"]["_meta"]["padding"] = json!("a".repeat(16_383 - empty.len()));
    let mut exact_crlf = serde_json::to_vec(&req).unwrap();
    assert_eq!(exact_crlf.len(), 16_383);
    exact_crlf.push(b'\r');
    peer.send_raw(&exact_crlf);
    assert_eq!(peer.reply()["id"], 50);
    let mut invalid_utf8 = br#"{"jsonrpc":"2.0","id":"x","method":"server/discover"}"#.to_vec();
    let marker = invalid_utf8.windows(3).position(|p| p == b"\"x\"").unwrap();
    invalid_utf8[marker + 1] = 0xff;
    peer.send_raw(&invalid_utf8);
    error(&peer.reply(), -32700, Value::Null);
    assert_eq!(
        peer.ask(modern(json!(53), "server/discover", json!({})))["id"],
        53,
        "bad UTF-8 must not poison the next frame"
    );
    let mut crlf = serde_json::to_vec(&modern(json!(51), "server/discover", json!({}))).unwrap();
    crlf.push(b'\r');
    peer.send_raw(&crlf);
    assert_eq!(peer.reply()["id"], 51);
    let mut unicode =
        serde_json::to_vec(&modern(json!("é😀"), "server/discover", json!({}))).unwrap();
    let at = unicode
        .windows(4)
        .position(|bytes| bytes == "😀".as_bytes())
        .unwrap();
    let tail = unicode.split_off(at + 1);
    peer.stdin.as_mut().unwrap().write_all(&unicode).unwrap();
    peer.stdin.as_mut().unwrap().flush().unwrap();
    peer.send_raw(&tail);
    assert_eq!(peer.reply()["id"], "é😀");
    peer.assert_success("trellis mcp");
    let mut incomplete = Peer::start(Some(&root));
    incomplete
        .stdin
        .as_mut()
        .unwrap()
        .write_all(
            fixture()["transcripts"]["incompleteEof"]["input"]
                .as_str()
                .unwrap()
                .as_bytes(),
        )
        .unwrap();
    let (_tx, substitute) = mpsc::channel();
    let lines = std::mem::replace(&mut incomplete.lines, substitute);
    incomplete.assert_success("trellis mcp");
    assert!(
        drain_stdout(lines).is_empty(),
        "unterminated input cannot be dispatched"
    );
    // A completed request remains silent after its cancellation and at EOF.
    let mut completed = Peer::start(Some(&root));
    assert_eq!(
        completed.ask(modern(json!(52), "server/discover", json!({})))["id"],
        52
    );
    let mut cancelled = fixture()["transcripts"]["completedCancellation"]["notification"].clone();
    cancelled["params"]["requestId"] = json!(52);
    completed.send_raw(serde_json::to_string(&cancelled).unwrap().as_bytes());
    let (_tx, substitute) = mpsc::channel();
    let lines = std::mem::replace(&mut completed.lines, substitute);
    completed.assert_success("trellis mcp");
    assert!(
        drain_stdout(lines).is_empty(),
        "cancelled completed request/EOF emitted a response"
    );
}

/// Everything Explore answers in full for the workspace, on a checkout whose files make every
/// number known: one complete Rust file with one call, and a JavaScript file that doesn't parse.
#[test]
fn the_workspace_answer_is_exact() {
    let tmp = tempfile::tempdir().unwrap();
    let root = checkout(tmp.path());
    fs::create_dir(root.join("src")).unwrap();
    fs::write(
        root.join("src/lib.rs"),
        "fn helper() {}\nfn run() { helper(); }\n",
    )
    .unwrap();
    fs::write(root.join("broken.js"), "function broken( {\n").unwrap();
    let mut peer = Peer::start(Some(&root));
    let mut arguments = workspace_arguments();
    arguments["detail"] = json!("full");
    let deadline = std::time::Instant::now() + trellis::testing::HANG_BACKSTOP;
    // The apps are listed once the daemon has built the checkout's architecture.
    let answer = loop {
        let reply = peer.ask(call(
            false,
            json!("exact"),
            "trellis_explore",
            arguments.clone(),
        ));
        let answer = reply["result"]["structuredContent"].clone();
        let apps = &answer["data"]["sections"][0]["meta"]["workspace"]["apps"];
        if apps["state"] == "ready" && answer["catchingUp"] == false {
            break answer;
        }
        assert!(
            answer["error"].is_null() || answer["error"]["code"] == "index_not_ready",
            "{answer}"
        );
        assert!(
            std::time::Instant::now() < deadline,
            "never settled: {answer}"
        );
        std::thread::yield_now();
    };

    let home = peer._home.path();
    let models_dir = if cfg!(target_os = "macos") {
        home.join("Library/Application Support/dev.squashmerge.trellis/models")
    } else {
        home.join("data/trellis/models")
    };
    let configuration = json!({
        "configFile":home.join(".config/trellis/config.toml"),
        "modelsDir":models_dir,
        "modelName":REVIEWED_MODEL_NAME,
        "modelRevision":REVIEWED_MODEL_REVISION,
        "modelPath":models_dir.join(REVIEWED_MODEL_NAME).join(REVIEWED_MODEL_REVISION),
        "backend":"cpu",
        "sources":{"modelsDir":"default","model":"default","backend":"environment"}});
    let mut rows = vec![json!({"type":"workspace_status","row":{
        "indexState":"ready","progress":null,"watcherDegraded":false,
        "toolVersion":trellis::mcp::catalog::TOOL_VERSION,
        "searchIndex":{"state":"unavailable","unavailableReason":"model_not_configured",
            "declarations":2,"embedded":0,"backend":"cpu","configuration":configuration}}})];
    // (language, complete files, partial files, calls)
    for (language, complete, partial, calls) in [
        ("java", 0, 0, 0),
        ("rust", 1, 0, 1),
        ("python", 0, 0, 0),
        ("javascript", 0, 1, 0),
        ("typescript", 0, 0, 0),
    ] {
        rows.push(json!({"type":"language","row":{
            "language":language,"nativeCoverageTier":"syntax",
            "coverage":{"selected":complete + partial,"complete":complete,"partial":partial,
                "failed":0,"unselected":0},
            "semantic":{"available":false,"producerId":null,"freshness":"unavailable",
                "coverage":{"selected":0,"complete":0,"partial":0,"failed":0,"unselected":0},
                "documentStatus":{"olderBasis":0,"catchingUp":0,"needsReimport":0},
                "note":"no semantic producer published; showing syntax",
                "partialReasons":null,"reimport":null,
                // #1637: with no producer, every call that was measured has no evidence.
                "sites":{"bound":0,"unresolved":0,"noEvidence":calls,"producerCalls":0,
                    "opaqueSkips":{"macroInvocation":0,"attributeItem":0,
                        "macroDefinition":0,"other":0}}}}}));
    }
    rows.push(json!({"type":"no_app","row":{"fileCount":2}}));
    let omitted: Vec<_> = [
        "callers",
        "callees",
        "references",
        "rules",
        "endpoints",
        "source",
        "metrics",
        "structure",
    ]
    .iter()
    .map(|aspect| json!({"aspect":aspect,"reason":"not_requested"}))
    .collect();
    let label = root.file_name().unwrap().to_str().unwrap();
    let page = json!({"offset":0,"nextOffset":null,"total":1});
    let limits = json!({"requestBytes":16384,"responseBytes":65536,"sourceBytes":16384,
        "sourceLines":200,"defaultLimit":20,"maxLimit":50,
        "pageBytes":24576,"calleeTextBytes":1024,"hintWorkMs":1000,"deadlineMs":5000,
        "concurrency":8});
    let labels = json!({"partial":true,"semanticStatus":[],"truncated":false,
        "truncationReason":null,"warnings":[]});
    let meta = json!({"endpoints":null,"native":null,"references":null,"rules":null,
        "source":null,"labels":labels,
        "workspace":{"workspaceLabel":label,"apps":{"state":"ready","total":0,"omitted":0},
            "limits":limits,"next":"To list the callers of a function, pass \
                `target:\"<path>::<name>\"`, `kind:\"symbol\"` and `aspects:[\"callers\"]`."}});
    let data = json!({
        "resolved":{"kind":"workspace","lookupKey":".","path":".",
            "identity":{"workspace":{"label":label}}},
        "candidates":[],"omitted":omitted,"page":page,
        "sections":[{"aspect":"declaration","page":page,"rows":rows,"meta":meta}]});
    assert!(answer["basis"]["indexRevision"].as_u64().unwrap() > 0);
    assert_eq!(
        answer,
        json!({"schemaVersion":1,"requestId":"exact",
            "workspace":root.canonicalize().unwrap(),"basis":answer["basis"],
            "catchingUp":false,"partial":true,"truncated":false,"truncationReason":null,
            "semanticStatus":[],"warnings":[],"data":data})
    );

    // #1941: a compact answer says whether search works, and why not, without the model's
    // configuration, which the full one above has.
    let compact = peer.ask(workspace_call(2));
    let mut search = answer["data"]["sections"][0]["rows"][0]["row"]["searchIndex"].clone();
    let configuration = search.as_object_mut().unwrap().remove("configuration");
    assert!(configuration.unwrap()["modelPath"].is_string());
    let described = &explore_rows(&compact, "workspace_status")[0]["searchIndex"];
    assert_eq!(*described, search, "{compact}");
    assert_eq!(described["unavailableReason"], "model_not_configured");
    peer.assert_success("trellis mcp");
}

#[test]
fn golden_modern_legacy_transcripts() {
    let tmp = tempfile::tempdir().unwrap();
    let root = checkout(tmp.path());
    for mode in ["modern", "legacy"] {
        let fixture = fixture();
        let transcript = &fixture["transcripts"][mode];
        let mut peer = Peer::start(Some(&root));
        let mut expected = transcript["response"].clone();
        if mode == "modern" {
            expected["result"]["_meta"]["io.modelcontextprotocol/serverInfo"]["version"] =
                json!(env!("CARGO_PKG_VERSION"));
        } else {
            expected["result"]["serverInfo"]["version"] = json!(env!("CARGO_PKG_VERSION"));
        }
        assert_eq!(peer.ask(transcript["request"].clone()), expected);
        if mode == "legacy" {
            peer.send_raw(
                serde_json::to_string(&transcript["initialized"])
                    .unwrap()
                    .as_bytes(),
            );
        }
        let legacy = mode == "legacy";
        let response = explored(&mut peer, legacy, json!("golden-explore"), None);
        exact_tool(&response, None, !legacy);
        peer.assert_success("trellis mcp");
    }
}

#[test]
fn ordinary_cancellation_and_eof_without_private_race_hook() {
    let tmp = tempfile::tempdir().unwrap();
    let root = checkout(tmp.path());
    for legacy in [false, true] {
        // Never released: a cancelled call may not have started the checkout.
        let held = tempfile::tempdir().unwrap();
        let startup = DaemonStartupHold::bind(held.path());
        let mut peer = Peer::start_with_phase_env(
            Some(&root),
            None,
            &[(
                "TRELLIS_TEST_DAEMON_STARTUP_SOCKET",
                startup.path.as_os_str(),
            )],
        );
        if legacy {
            ready_legacy(&mut peer)
        }
        let active = call(
            legacy,
            json!("cancel-me"),
            "trellis_search",
            json!({"schemaVersion":1,"query":"a"}),
        );
        let cancelled = json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":"cancel-me","reason":"client no longer needs response"}});
        let sentinel = if legacy {
            request(json!("after-cancel"), "tools/list", json!({}))
        } else {
            modern(json!("after-cancel"), "server/discover", json!({}))
        };
        // One write gives the reader an ordinary input burst, not a barrier between
        // prepare and commit. The old reply may already be committed before cancellation.
        let burst = format!("{}\n{}\n{}\n", active, cancelled, sentinel);
        peer.stdin
            .as_mut()
            .unwrap()
            .write_all(burst.as_bytes())
            .unwrap();
        peer.stdin.as_mut().unwrap().flush().unwrap();
        let mut reply = peer.reply();
        if reply["id"] == "cancel-me" {
            exact_tool(&reply, Some("index_not_ready"), !legacy);
            reply = peer.reply();
        }
        assert_eq!(reply["id"], "after-cancel");
        assert!(reply["result"].is_object());
        let (_tx, substitute) = mpsc::channel();
        let lines = std::mem::replace(&mut peer.lines, substitute);
        peer.assert_success("trellis mcp");
        assert!(
            drain_stdout(lines).is_empty(),
            "cancellation/EOF emitted an extra response"
        );
    }
    // EOF during an ordinary request can race a completed response. It must
    // terminate without emitting a partial frame or any response after shutdown.
    let mut peer = Peer::start(Some(&root));
    let active = modern(json!("eof-request"), "tools/list", json!({}));
    peer.send_raw(serde_json::to_string(&active).unwrap().as_bytes());
    let (_tx, substitute) = mpsc::channel();
    let lines = std::mem::replace(&mut peer.lines, substitute);
    peer.assert_success("trellis mcp");
    let all = drain_stdout(lines);
    assert!(all.len() <= 1, "EOF cannot cause duplicate outcomes");
    for line in all {
        assert_reply_cap(&line);
        assert_eq!(
            line.last(),
            Some(&b'\n'),
            "EOF response must be a complete line"
        );
        let value: Value = serde_json::from_slice(&line).unwrap();
        assert_eq!(value["id"], "eof-request");
    }
}

#[test]
fn linked_git_worktrees_get_distinct_selected_markers() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("main-checkout");
    fn git(cwd: &Path, home: &Path, args: &[&str]) {
        let mut command = Command::new("git");
        command
            .current_dir(cwd)
            .args(args)
            .env("HOME", home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", Path::new("/dev/null"))
            .env("GIT_AUTHOR_NAME", "Fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
            .env("GIT_COMMITTER_NAME", "Fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid");
        let result = bounded_output(command);
        assert!(
            result.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    git(
        tmp.path(),
        tmp.path(),
        &["init", "--quiet", repo.to_str().unwrap()],
    );
    git(
        &repo,
        tmp.path(),
        &["commit", "--allow-empty", "--quiet", "-m", "fixture root"],
    );
    let one = tmp.path().join("linked-one");
    let two = tmp.path().join("linked-two");
    for path in [&one, &two] {
        git(
            &repo,
            tmp.path(),
            &[
                "worktree",
                "add",
                "--quiet",
                "--detach",
                path.to_str().unwrap(),
                "HEAD",
            ],
        );
    }
    fn gitdir(root: &Path) -> PathBuf {
        let pointer = fs::read_to_string(root.join(".git")).unwrap();
        assert!(pointer.starts_with("gitdir: "));
        let relative = pointer.trim_end().strip_prefix("gitdir: ").unwrap();
        fs::canonicalize(root.join(relative)).unwrap()
    }
    let git_one = gitdir(&one);
    let git_two = gitdir(&two);
    assert_ne!(
        git_one, git_two,
        "different linked worktrees need distinct Git dirs"
    );
    let mut ids = Vec::new();
    for (root, label, git) in [
        (&one, "linked-one", &git_one),
        (&two, "linked-two", &git_two),
    ] {
        let mut peer = Peer::start(Some(root));
        no_db_under(peer._home.path());
        let result = explored(&mut peer, false, json!(1), None);
        exact_tool_for_id(&result, &json!(1), None, true);
        assert_eq!(
            result["result"]["structuredContent"]["data"]["resolved"]["identity"]["workspace"]["label"],
            label
        );
        let marker = git.join("trellis/workspace-id");
        ids.push(fs::read(&marker).unwrap());
        assert!(
            !root.join(".git/trellis/workspace-id").exists(),
            "pointer file must not be treated as directory"
        );
        peer.assert_success("trellis mcp");
        let mut reopened = Peer::start_in(None, Some(root));
        let result = explored(&mut reopened, false, json!(2), None);
        exact_tool_for_id(&result, &json!(2), None, true);
        assert_eq!(
            result["result"]["structuredContent"]["data"]["resolved"]["identity"]["workspace"]["label"],
            label
        );
        reopened.assert_success("trellis mcp");
        assert_eq!(
            fs::read(&marker).unwrap(),
            *ids.last().unwrap(),
            "restart must adopt selected pointer marker"
        );
    }
    assert_ne!(
        ids[0], ids[1],
        "two real linked worktrees must not share a workspace UUID marker"
    );
}

#[test]
fn per_call_linked_worktree_selection_and_closed_failures() {
    assert_eq!(
        fixture()["workspaceSelection"],
        json!({
        "inputField":"workspace","maxUtf8Bytes":4096,"attemptedValueBytes":256,
        "resolvedFields":["workspace","catchingUp"],
        "reasons":["not_absolute","not_checkout","identity_changed","unavailable"]})
    );
    fn git(cwd: &Path, args: &[&str]) {
        let output = Command::new("git")
            .current_dir(cwd)
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "Fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
            .env("GIT_COMMITTER_NAME", "Fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let temp = tempfile::tempdir().unwrap();
    let main = temp.path().join("main");
    git(temp.path(), &["init", "--quiet", main.to_str().unwrap()]);
    git(
        &main,
        &["commit", "--allow-empty", "--quiet", "-m", "fixture"],
    );
    let linked = temp.path().join("linked");
    git(
        &main,
        &[
            "worktree",
            "add",
            "--quiet",
            "--detach",
            linked.to_str().unwrap(),
            "HEAD",
        ],
    );
    let main = main.canonicalize().unwrap();
    let linked = linked.canonicalize().unwrap();
    let git_pointer = fs::read_to_string(linked.join(".git")).unwrap();
    let linked_git =
        fs::canonicalize(linked.join(git_pointer.trim().strip_prefix("gitdir: ").unwrap()))
            .unwrap();
    let linked_marker = linked_git.join("trellis/workspace-id");
    for legacy in [false, true] {
        let mut peer = Peer::start(Some(&main));
        if legacy {
            ready_legacy(&mut peer);
        }
        let describe = |peer: &mut Peer, id: i64, args: Value| {
            let mut arguments = workspace_arguments();
            arguments
                .as_object_mut()
                .unwrap()
                .extend(args.as_object().unwrap().clone());
            peer.ask(call(legacy, json!(id), "trellis_explore", arguments))
        };
        let selected = explored(&mut peer, legacy, json!(10), Some(&linked));
        assert_eq!(
            selected["result"]["structuredContent"]["workspace"],
            json!(linked)
        );
        assert_eq!(
            selected["result"]["structuredContent"]["data"]["resolved"]["identity"]["workspace"]["label"],
            "linked"
        );
        assert!(linked_marker.exists());
        for (offset, (name, mut arguments)) in default_calls().into_iter().enumerate().skip(1) {
            arguments["workspace"] = json!(linked);
            let answer = peer.ask(call(legacy, json!(30 + offset), name, arguments));
            tool(&answer, None, !legacy);
            let data = &answer["result"]["structuredContent"]["data"];
            if name == "trellis_search" {
                assert_eq!(data["hits"], json!([]));
            } else {
                assert_eq!(data["outcome"], "not_found", "{answer}");
            }
            assert_eq!(
                answer["result"]["structuredContent"]["workspace"],
                json!(linked)
            );
            assert!(answer["result"]["structuredContent"]["catchingUp"].is_boolean());
        }
        let launch = explored(&mut peer, legacy, json!(11), None);
        assert_eq!(
            launch["result"]["structuredContent"]["workspace"],
            json!(main)
        );
        assert_eq!(
            launch["result"]["structuredContent"]["data"]["resolved"]["identity"]["workspace"]["label"],
            "main"
        );
        let relative = json!("relative");
        let answer = describe(
            &mut peer,
            12,
            json!({"schemaVersion":1,"workspace":relative}),
        );
        tool(&answer, Some("workspace_selection_failed"), !legacy);
        let envelope = &answer["result"]["structuredContent"];
        assert!(envelope.get("workspace").is_none());
        assert!(envelope.get("catchingUp").is_none());
        assert_eq!(envelope["error"]["reason"], "not_absolute");
        assert_eq!(envelope["error"]["attemptedWorkspace"]["value"], relative);
        assert_eq!(envelope["error"]["currentBasis"], Value::Null);
        let symlink = temp.path().join("link-to-linked");
        if !symlink.exists() {
            std::os::unix::fs::symlink(&linked, &symlink).unwrap();
        }
        let answer = describe(
            &mut peer,
            14,
            json!({"schemaVersion":1,"workspace":symlink}),
        );
        tool(&answer, Some("workspace_selection_failed"), !legacy);
        assert_eq!(
            answer["result"]["structuredContent"]["error"]["reason"],
            "not_checkout"
        );
        for (offset, (value, json_type)) in [
            (Value::Null, "null"),
            (json!(true), "boolean"),
            (json!(42), "number"),
            (json!([]), "array"),
            (json!({"unexpected":"content"}), "object"),
        ]
        .into_iter()
        .enumerate()
        {
            let invalid = describe(
                &mut peer,
                150 + offset as i64,
                json!({"schemaVersion":1,"workspace":value}),
            );
            tool(&invalid, Some("invalid_request"), !legacy);
            assert!(
                invalid.get("error").is_none(),
                "not JSON-RPC invalid_params"
            );
            let result = &invalid["result"]["structuredContent"];
            assert_eq!(
                result["error"]["attemptedWorkspace"],
                json!({"kind":"invalid_type","jsonType":json_type}),
            );
            assert_eq!(result["error"]["currentBasis"], Value::Null);
            assert_eq!(result["error"]["currentContentHash"], Value::Null);
            assert!(result.get("workspace").is_none());
            assert!(result.get("catchingUp").is_none());
        }
        let long = format!("{}😀", "é".repeat(2047));
        let invalid = describe(&mut peer, 16, json!({"schemaVersion":1,"workspace":long}));
        tool(&invalid, Some("invalid_request"), !legacy);
        let attempt = &invalid["result"]["structuredContent"]["error"]["attemptedWorkspace"];
        assert_eq!(attempt["utf8Bytes"], 4098);
        assert_eq!(attempt["value"].as_str().unwrap().len(), 256);
        assert_eq!(attempt["truncated"], true);
        assert_eq!(
            describe(&mut peer, 17, json!({"schemaVersion":1}))["result"]["structuredContent"]["workspace"],
            json!(main)
        );
        peer.assert_success("trellis mcp");
    }
}

/// #2082: a question about an ordinary checkout checks its common directory many times, and starts
/// Git for none of them.
#[test]
fn a_question_about_a_linked_worktree_starts_no_git_for_its_common_directory() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let (main, linked) = git_linked_fixture(temp.path());
    let search = std::env::var_os("PATH").unwrap();
    let git = std::env::split_paths(&search)
        .map(|dir| dir.join("git"))
        .find(|path| path.is_file())
        .expect("git on PATH");
    let (bin, log) = (temp.path().join("bin"), temp.path().join("git.log"));
    fs::create_dir(&bin).unwrap();
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexec '{}' \"$@\"\n",
        log.display(),
        git.display()
    );
    fs::write(bin.join("git"), script).unwrap();
    fs::set_permissions(bin.join("git"), fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::join_paths([bin].into_iter().chain(std::env::split_paths(&search)));
    let mut peer = Peer::start_with_phase_env(Some(&main), None, &[("PATH", &path.unwrap())]);
    // The daemon may start Git for other reasons, such as the status of the files.
    let lookups = || {
        let calls = fs::read_to_string(&log).unwrap_or_default();
        calls.matches("--git-common-dir").count()
    };
    let answer = explored(&mut peer, false, json!(1), Some(&linked));
    assert_eq!(
        answer["result"]["structuredContent"]["workspace"],
        json!(linked)
    );
    assert_eq!(lookups(), 0, "{:?}", fs::read_to_string(&log));
    // An empty `.git` is left to Git, which shows that the calls are recorded.
    let unusual = temp.path().canonicalize().unwrap().join("unusual");
    fs::create_dir_all(unusual.join(".git")).unwrap();
    let answer = peer.ask(explore_in(false, json!(2), Some(&unusual)));
    tool(&answer, Some("workspace_selection_failed"), true);
    assert_ne!(lookups(), 0);
    peer.assert_success("trellis mcp");
}

/// #839: a client launched in checkout A may select any verified local Git
/// checkout B, sharing no Git common directory with A: a separate `git init`
/// repository and a `git clone --local` copy. Each answer is B's evidence and
/// names B as its top-level `workspace`.
#[test]
fn per_call_selection_admits_unrelated_checkouts() {
    let temp = tempfile::tempdir().unwrap();
    let launch = temp.path().join("launch");
    git_selection(temp.path(), &["init", "--quiet", launch.to_str().unwrap()]);
    fs::write(
        launch.join("launch.py"),
        "def only_in_launch():\n    pass\n",
    )
    .unwrap();
    git_selection(&launch, &["add", "."]);
    git_selection(&launch, &["commit", "--quiet", "-m", "launch"]);
    let unrelated = temp.path().join("unrelated");
    git_selection(
        temp.path(),
        &["init", "--quiet", unrelated.to_str().unwrap()],
    );
    fs::write(
        unrelated.join("unrelated.py"),
        "def only_in_unrelated():\n    pass\n",
    )
    .unwrap();
    git_selection(&unrelated, &["add", "."]);
    git_selection(&unrelated, &["commit", "--quiet", "-m", "unrelated"]);
    let clone = temp.path().join("clone");
    git_selection(
        temp.path(),
        &[
            "clone",
            "--quiet",
            "--local",
            launch.to_str().unwrap(),
            clone.to_str().unwrap(),
        ],
    );
    // The clone has its own Git directory; an uncommitted edit is its own work.
    fs::write(clone.join("edit.py"), "def only_in_clone():\n    pass\n").unwrap();
    let launch = launch.canonicalize().unwrap();
    let unrelated = unrelated.canonicalize().unwrap();
    let clone = clone.canonicalize().unwrap();
    let mut peer = Peer::start(Some(&launch));
    let mut id = 10;
    for (selected, label, only, absent, file) in [
        (
            &unrelated,
            "unrelated",
            "only_in_unrelated",
            "only_in_launch",
            "unrelated.py",
        ),
        (
            &clone,
            "clone",
            "only_in_clone",
            "only_in_unrelated",
            "edit.py",
        ),
    ] {
        id += 1;
        let status = explored(&mut peer, false, json!(id), Some(selected));
        assert_eq!(
            status["result"]["structuredContent"]["data"]["resolved"]["identity"]["workspace"]["label"],
            label
        );
        let mut ask = |name: &str, mut arguments: Value| {
            id += 1;
            arguments["workspace"] = json!(selected);
            let answer = peer.ask(call(false, json!(id), name, arguments));
            tool(&answer, None, true);
            let envelope = answer["result"]["structuredContent"].clone();
            assert_eq!(envelope["workspace"], json!(selected), "{answer}");
            envelope
        };
        let found = ask(
            "trellis_search",
            json!({"schemaVersion":1,"query":only,"match":"name"}),
        );
        let symbols = found["data"]["hits"].as_array().unwrap();
        assert!(
            symbols
                .iter()
                .any(|symbol| spelled_hit(symbol)["name"] == only),
            "{found}"
        );
        let missing = ask(
            "trellis_search",
            json!({"schemaVersion":1,"query":absent,"match":"name"}),
        );
        assert_eq!(missing["data"]["hits"], json!([]), "{missing}");
        let source = ask(
            "trellis_explore",
            json!({"schemaVersion":1,"target":file,"kind":"file","aspects":["source"]}),
        );
        assert!(source.to_string().contains(only), "{source}");
    }
    let back = explored(&mut peer, false, json!(99), None);
    assert_eq!(
        back["result"]["structuredContent"]["workspace"],
        json!(launch)
    );
    peer.assert_success("trellis mcp");
}

#[test]
fn catalog_rejects_contradictory_unresolved_and_resolved_failures() {
    let catalog: Value =
        serde_json::from_str(include_str!("../fixtures/mcp/default-catalog-full.json")).unwrap();
    assert_eq!(catalog.as_array().unwrap().len(), 3);
    for entry in catalog.as_array().unwrap() {
        // #864: one `Failure` per tool, the last root branch (written in place, #1645). An
        // answering `workspace` requires `catchingUp` and excludes the unresolved
        // `attemptedWorkspace` and `reason`; without a workspace there is no `catchingUp`.
        let failure = entry["outputSchema"]["oneOf"]
            .as_array()
            .unwrap()
            .last()
            .unwrap();
        assert_eq!(failure["if"], json!({"required":["workspace"]}));
        assert_eq!(failure["then"]["required"], json!(["catchingUp"]));
        let excluded = &failure["then"]["properties"]["error"]["properties"];
        assert_eq!(excluded["attemptedWorkspace"], json!(false));
        assert_eq!(excluded["reason"], json!(false));
        assert_eq!(failure["else"], json!({"not":{"required":["catchingUp"]}}));
        let error = &failure["properties"]["error"];
        assert_eq!(error["additionalProperties"], false);
        assert_eq!(
            error["properties"]["attemptedWorkspace"]["additionalProperties"],
            false
        );
    }
}

pub(crate) fn git_selection(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "Fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
        .env("GIT_COMMITTER_NAME", "Fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}
pub(crate) fn git_linked_fixture(temp: &Path) -> (PathBuf, PathBuf) {
    let main = temp.join("main");
    git_selection(temp, &["init", "--quiet", main.to_str().unwrap()]);
    git_selection(
        &main,
        &["commit", "--allow-empty", "--quiet", "-m", "fixture"],
    );
    let linked = temp.join("linked");
    git_selection(
        &main,
        &[
            "worktree",
            "add",
            "--quiet",
            "--detach",
            linked.to_str().unwrap(),
            "HEAD",
        ],
    );
    (main.canonicalize().unwrap(), linked.canonicalize().unwrap())
}
fn linked_marker(linked: &Path) -> PathBuf {
    let pointer = fs::read_to_string(linked.join(".git")).unwrap();
    fs::canonicalize(linked.join(pointer.trim().strip_prefix("gitdir: ").unwrap()))
        .unwrap()
        .join("trellis/workspace-id")
}

#[test]
fn selected_clone_failure_is_resolved_and_does_not_kill_the_session() {
    for legacy in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let (main, linked) = git_linked_fixture(temp.path());
        let socket = temp.path().join("phase.sock");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let mut peer = Peer::start_with_phase(Some(&main), None, Some(("selected_clone", &socket)));
        if legacy {
            ready_legacy(&mut peer);
        }
        peer.send_raw(
            serde_json::to_string(&explore_in(legacy, json!(8), Some(&linked)))
                .unwrap()
                .as_bytes(),
        );
        let marker = linked_marker(&linked);
        phase_barrier(&listener, "selected_clone", || {
            fs::remove_file(&marker).unwrap()
        });
        let reply = peer.reply();
        tool(&reply, Some("root_changed"), !legacy);
        assert_eq!(
            reply["result"]["structuredContent"]["workspace"],
            json!(linked)
        );
        assert_eq!(reply["result"]["structuredContent"]["catchingUp"], true);
        assert_eq!(
            reply["result"]["structuredContent"]["error"]["currentBasis"],
            Value::Null
        );
        peer.assert_success("daemon panic cannot interrupt thin client");
    }
}

#[test]
fn final_resolved_drift_is_attributed_for_every_tool_and_both_modes() {
    for legacy in [false, true] {
        for (index, (name, arguments)) in default_calls().into_iter().enumerate() {
            for explicit in [false, true] {
                let temp = tempfile::tempdir().unwrap();
                let (main, linked) = git_linked_fixture(temp.path());
                let root = if explicit { &linked } else { &main };
                let stage = if explicit {
                    "selected_final"
                } else {
                    "launch_final"
                };
                let socket = temp.path().join("phase.sock");
                let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
                let mut peer = Peer::start_with_fixture_home_args(
                    tempfile::tempdir().unwrap(),
                    Some(&main),
                    None,
                    Some((stage, &socket)),
                    None,
                    &[],
                    &[],
                );
                if legacy {
                    ready_legacy(&mut peer);
                }
                let mut args = arguments.clone();
                if explicit {
                    args["workspace"] = json!(linked);
                }
                peer.send_raw(
                    serde_json::to_string(&call(legacy, json!(index), name, args))
                        .unwrap()
                        .as_bytes(),
                );
                if index % 2 == 0 {
                    let marker = if explicit {
                        linked_marker(root)
                    } else {
                        root.join(".git/trellis/workspace-id")
                    };
                    let mut saved = Vec::new();
                    phase_barrier(&listener, stage, || {
                        saved = fs::read(&marker).unwrap();
                        fs::remove_file(&marker).unwrap();
                    });
                    let reply = peer.reply();
                    tool(&reply, Some("root_changed"), !legacy);
                    let envelope = &reply["result"]["structuredContent"];
                    assert_eq!(envelope["workspace"], json!(root));
                    assert_eq!(envelope["catchingUp"], true);
                    assert_eq!(envelope["error"]["currentBasis"], Value::Null);
                    assert!(envelope["error"].get("reason").is_none());
                    fs::write(&marker, saved).unwrap();
                } else {
                    let moved = temp.path().join(if explicit {
                        "moved-linked"
                    } else {
                        "moved-main"
                    });
                    phase_barrier(&listener, stage, || fs::rename(root, &moved).unwrap());
                    let reply = peer.reply();
                    tool(&reply, Some("root_changed"), !legacy);
                    assert_eq!(
                        reply["result"]["structuredContent"]["workspace"],
                        json!(root)
                    );
                    assert_eq!(
                        reply["result"]["structuredContent"]["error"]["currentBasis"],
                        Value::Null
                    );
                    fs::rename(moved, root).unwrap();
                }
                peer.assert_success("trellis mcp");
            }
        }
    }
}

/// A PATH whose `git` outlasts the 750 ms lookup bound while `flag` exists:
/// only the first run after it appears when `once`, every run otherwise.
/// Unstalled, the fixture's common-directory lookups are answered as fixed
/// fixture input, so a selection's own bounded lookups never wait on real Git
/// startup on a loaded host (#197); other commands run the real Git.
///
/// An ordinary checkout's lookup needs no Git (#2082). A process that is to run this one also gets
/// `GIT_OBJECT_DIRECTORY`, set to where the objects are anyway, which leaves every lookup to Git.
fn stalling_git_path(
    temp: &Path,
    flag: &Path,
    once: bool,
    checkouts: (&Path, &Path),
) -> std::ffi::OsString {
    let git = stalling_git(temp, flag, once, checkouts);
    let search = std::env::var_os("PATH").unwrap();
    std::env::join_paths(
        std::iter::once(git.parent().unwrap().to_path_buf()).chain(std::env::split_paths(&search)),
    )
    .unwrap()
}

/// The `git` executable [`stalling_git_path`] puts first on its PATH, for an
/// in-process fixture connection to run in place of the one on `PATH`.
fn stalling_git(temp: &Path, flag: &Path, once: bool, (main, linked): (&Path, &Path)) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let search = std::env::var_os("PATH").unwrap();
    let git = std::env::split_paths(&search)
        .map(|dir| dir.join("git"))
        .find(|path| path.is_file())
        .expect("git on PATH");
    let common = main.join(".git").canonicalize().unwrap();
    let armed = if once {
        format!("rm '{}' 2>/dev/null", flag.display())
    } else {
        format!("[ -e '{}' ]", flag.display())
    };
    let bin = temp.join("bin");
    fs::create_dir(&bin).unwrap();
    fs::write(
        bin.join("git"),
        format!(
            r#"#!/bin/sh
if {armed}; then exec sleep 3; fi
if [ "$#" -eq 5 ] && [ "$1" = -C ] &&
   [ "$3" = rev-parse ] && [ "$4" = --path-format=absolute ] &&
   [ "$5" = --git-common-dir ]; then
  case "$2" in '{}'|'{}') printf '%s\n' '{}'; exit 0 ;; esac
fi
exec '{}' "$@"
"#,
            main.display(),
            linked.display(),
            common.display(),
            git.display()
        ),
    )
    .unwrap();
    fs::set_permissions(bin.join("git"), fs::Permissions::from_mode(0o755)).unwrap();
    bin.join("git")
}

/// #131: a final selected check whose Git lookup outlives its bound (a loaded
/// host) proves no root change. The call retries within its deadline and
/// answers; it was `root_changed`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn final_selected_check_survives_a_slow_git_lookup() {
    use trellis::daemon::registry::CheckoutRegistry;
    use trellis::store::topology::{TopologyRoots, WorkspaceIdentity};
    let temp = tempfile::tempdir().unwrap();
    let (main, linked) = git_linked_fixture(temp.path());
    let identity = WorkspaceIdentity::discover(Some(&main), &main)
        .unwrap()
        .attach_marker()
        .unwrap();
    let topology =
        TopologyRoots::isolated_for_tests(temp.path().join("cache"), temp.path().join("data"));
    let mut registry = CheckoutRegistry::with_roots(topology);
    registry.attach_launch(301, &identity).unwrap();
    let selected = registry.select(301, &identity, &linked).unwrap();
    let runtime = registry.activate(&selected.identity.root_key).unwrap();
    tokio::time::timeout(trellis::testing::HANG_BACKSTOP, async {
        loop {
            if let Ok((response, catching_up)) = runtime.evidence_response()
                && response.finish(()).is_ok()
                && !catching_up
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("linked checkout did not settle before the final-check fixture");
    runtime
        .freeze_mcp_call_clock_for_tests(std::time::Instant::now() - trellis::mcp::CALL_DEADLINE);
    let clock = runtime.clone();
    let hooks = trellis::mcp::TransportHooksForTests {
        paused_clock_for_tests: Some(std::sync::Arc::new(move || {
            clock.mcp_call_clock_now_for_tests()
        })),
        ..Default::default()
    };
    let slow = temp.path().join("slow-next-git");
    // Membership is fixed fixture input here; this test exercises final-check
    // retry, not real Git startup during the preceding bounded selection.
    let search = std::env::var_os("PATH").unwrap();
    let git = std::env::split_paths(&search)
        .map(|dir| dir.join("git"))
        .find(|path| path.is_file())
        .expect("git on PATH");
    let common = main.join(".git").canonicalize().unwrap();
    let bin = temp.path().join("bin");
    fs::create_dir(&bin).unwrap();
    fs::write(
        bin.join("git"),
        format!(
            r#"#!/bin/sh
if [ "$#" -eq 5 ] && [ "$1" = -C ] &&
   [ "$3" = rev-parse ] && [ "$4" = --path-format=absolute ] &&
   [ "$5" = --git-common-dir ]; then
  case "$2" in '{}'|'{}')
    if [ -e '{}' ] && rm '{}'; then exec sleep 3; fi
    printf '%s\n' '{}'
    exit 0 ;;
  esac
fi
exec '{}' "$@"
"#,
            main.display(),
            linked.display(),
            slow.display(),
            slow.display(),
            common.display(),
            git.display(),
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(bin.join("git"), fs::Permissions::from_mode(0o755)).unwrap();
    let socket = temp.path().join("phase.sock");
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    // This connection's own barrier and Git, never process environment that
    // the other tests in this binary read (#869).
    let hooks = trellis::mcp::TransportHooksForTests {
        scope: trellis::testing::FixtureScope {
            phase: Some(trellis::testing::PhaseBarrier::new(
                "selected_final",
                &socket,
            )),
            git: Some(bin.join("git")),
        },
        ..hooks
    };
    struct FixtureGuard {
        client: Option<std::os::unix::net::UnixStream>,
        session: Option<std::thread::JoinHandle<std::io::Result<()>>>,
        reader: Option<std::thread::JoinHandle<()>>,
    }
    impl Drop for FixtureGuard {
        fn drop(&mut self) {
            if let Some(client) = &self.client {
                let _ = client.shutdown(std::net::Shutdown::Both);
            }
            if let Some(reader) = self.reader.take() {
                let _ = reader.join();
            }
            if let Some(session) = self.session.take() {
                let _ = session.join();
            }
        }
    }
    let mut cleanup = FixtureGuard {
        client: None,
        session: None,
        reader: None,
    };
    let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
    let (client, mut reader, session) = hooked_session(&identity, &registry, 301, None, hooks);
    cleanup.client = Some(client);
    cleanup.session = Some(session);
    writeln!(
        cleanup.client.as_mut().unwrap(),
        "{}",
        explore_in(false, json!(1), Some(&linked))
    )
    .unwrap();
    let (reply_tx, reply_rx) = mpsc::sync_channel(1);
    cleanup.reader = Some(std::thread::spawn(move || {
        let _ = reply_tx.send(next_reply(&mut reader));
    }));
    phase_barrier_before_reply(&listener, "selected_final", Some(&reply_rx), || {
        fs::write(&slow, b"").unwrap()
    });
    let reply = reply_rx
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .unwrap();
    cleanup.reader.take().unwrap().join().unwrap();
    assert!(!slow.exists(), "the final check ran no Git lookup");
    tool(&reply, None, true);
    assert_eq!(
        reply["result"]["structuredContent"]["workspace"],
        json!(linked)
    );
    cleanup
        .client
        .take()
        .unwrap()
        .shutdown(std::net::Shutdown::Both)
        .unwrap();
    cleanup.session.take().unwrap().join().unwrap().unwrap();
}

/// #131 review: a final selected check that keeps stalling waits off the
/// connection's decision path. Call B, finished while A's check stalls, is
/// answered at once; A is `deadline_exceeded` at its own deadline. A check
/// retried in place would answer A first and B only after A's deadline.
#[test]
fn a_stalled_final_check_does_not_hold_other_calls() {
    let temp = tempfile::tempdir().unwrap();
    let (main, linked) = git_linked_fixture(temp.path());
    let stalled = temp.path().join("stall-git");
    let path = stalling_git_path(temp.path(), &stalled, false, (&main, &linked));
    let objects = main.join(".git/objects");
    let socket = temp.path().join("phase.sock");
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let mut peer = Peer::start_with_phase_env(
        Some(&main),
        Some(("selected_final", &socket)),
        &[
            ("PATH", path.as_os_str()),
            ("GIT_OBJECT_DIRECTORY", objects.as_os_str()),
        ],
    );
    let describe = |id: Value, workspace: Option<&Path>| {
        serde_json::to_string(&explore_in(false, id, workspace)).unwrap()
    };
    // Warm both checkouts so neither later call races a cold activation.
    explored(&mut peer, false, json!(0), None);
    let warm = std::time::Instant::now() + trellis::testing::HANG_BACKSTOP;
    loop {
        peer.send_raw(describe(json!(1), Some(&linked)).as_bytes());
        phase_barrier(&listener, "selected_final", || {});
        let reply = peer.reply();
        if reply["result"]["structuredContent"]["error"]["code"] != "index_not_ready" {
            tool(&reply, None, true);
            break;
        }
        assert!(std::time::Instant::now() < warm, "no index: {reply}");
    }
    // A reaches its final check; B is read and finishes while A's lookups stall.
    peer.send_raw(describe(json!("A"), Some(&linked)).as_bytes());
    phase_barrier(&listener, "selected_final", || {
        fs::write(&stalled, b"").unwrap();
        peer.send_raw(describe(json!("B"), None).as_bytes());
    });
    let first = peer.reply();
    let second = peer.reply();
    fs::remove_file(&stalled).unwrap();
    assert_eq!(
        first["id"], "B",
        "B waited behind A's stalled check: {first}"
    );
    tool(&first, None, true);
    assert_eq!(second["id"], "A", "{second}");
    tool(&second, Some("deadline_exceeded"), true);
    peer.assert_success("trellis mcp");
}

/// Serve every phase pause on `listener` until the test ends, each on its own
/// thread so one held pause never delays another. `hold` sees each pause's
/// stage and returns when to release it (`None`: at once).
fn serve_pauses(
    listener: &std::os::unix::net::UnixListener,
    hold: impl FnMut(&str) -> Option<std::time::Instant> + Send + 'static,
) {
    let listener = listener.try_clone().unwrap();
    let hold = std::sync::Arc::new(std::sync::Mutex::new(hold));
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let hold = hold.clone();
            std::thread::spawn(move || {
                let mut stage = String::new();
                BufReader::new(stream.try_clone().unwrap())
                    .read_line(&mut stage)
                    .unwrap();
                let at = (hold.lock().unwrap())(stage.trim_end());
                if let Some(at) = at {
                    std::thread::sleep(at.saturating_duration_since(std::time::Instant::now()));
                }
                let _ = stream.write_all(b"x");
            });
        }
    });
}

fn explore_frame(id: Value, workspace: Option<&Path>) -> Vec<u8> {
    serde_json::to_vec(&explore_in(false, id, workspace)).unwrap()
}

/// Frozen call clocks and a parked final-check helper for the two deadline
/// ordering tests below. Every installed read gate is opened before teardown.
struct FinalRecheckFixture {
    stalled: PathBuf,
    linked: PathBuf,
    listener: std::os::unix::net::UnixListener,
    launch: std::sync::Arc<trellis::daemon::registry::CheckoutRuntime>,
    selected: std::sync::Arc<trellis::daemon::registry::CheckoutRuntime>,
    read_gate: Option<ReadGate>,
    client: Option<std::os::unix::net::UnixStream>,
    reader: Option<BufReader<std::os::unix::net::UnixStream>>,
    session: Option<std::thread::JoinHandle<std::io::Result<()>>>,
}

impl FinalRecheckFixture {
    async fn new(temp: &Path) -> Self {
        use trellis::daemon::registry::CheckoutRegistry;
        use trellis::store::topology::{TopologyRoots, WorkspaceIdentity};
        let (main, linked) = git_linked_fixture(temp);
        let identity = WorkspaceIdentity::discover(Some(&main), &main)
            .unwrap()
            .attach_marker()
            .unwrap();
        let topology = TopologyRoots::isolated_for_tests(temp.join("cache"), temp.join("data"));
        let mut registry = CheckoutRegistry::with_roots(topology);
        registry.attach_launch(302, &identity).unwrap();
        let launch = registry.activate(&identity.root_key).unwrap();
        let selection = registry.select(302, &identity, &linked).unwrap();
        let selected = registry.activate(&selection.identity.root_key).unwrap();
        for runtime in [&launch, &selected] {
            tokio::time::timeout(trellis::testing::HANG_BACKSTOP, async {
                loop {
                    if let Ok((response, catching_up)) = runtime.evidence_response()
                        && response.finish(()).is_ok()
                        && !catching_up
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
            })
            .await
            .expect("checkout did not settle before the final-recheck fixture");
        }
        let origin = std::time::Instant::now() - trellis::mcp::CALL_DEADLINE;
        launch.freeze_mcp_call_clock_for_tests(origin);
        selected.freeze_mcp_call_clock_for_tests(origin);
        let clock = launch.clone();
        let stalled = temp.join("stall-git");
        let socket = temp.join("phase.sock");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        // This connection's own barrier and Git, never process environment
        // that the other tests in this binary read (#869).
        let hooks = trellis::mcp::TransportHooksForTests {
            paused_clock_for_tests: Some(std::sync::Arc::new(move || {
                clock.mcp_call_clock_now_for_tests()
            })),
            scope: trellis::testing::FixtureScope {
                phase: Some(trellis::testing::PhaseBarrier::new(
                    "selected_final,final_recheck",
                    &socket,
                )),
                git: Some(stalling_git(temp, &stalled, false, (&main, &linked))),
            },
            ..Default::default()
        };
        let mut fixture = Self {
            stalled,
            linked,
            listener,
            launch,
            selected,
            read_gate: None,
            client: None,
            reader: None,
            session: None,
        };
        let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
        let (client, reader, session) = hooked_session(&identity, &registry, 302, None, hooks);
        fixture.client = Some(client);
        fixture.reader = Some(reader);
        fixture.session = Some(session);
        fixture
    }

    fn advance(&self, by: Duration) {
        self.launch.advance_mcp_clock_for_tests(by);
        self.selected.advance_mcp_clock_for_tests(by);
    }

    fn send(&mut self, frame: &Value) {
        writeln!(self.client.as_mut().unwrap(), "{frame}").unwrap();
    }

    fn reply(&mut self) -> Value {
        next_reply(self.reader.as_mut().unwrap())
    }

    fn start_a(&mut self) {
        self.send(&serde_json::from_slice(&explore_frame(json!("A"), Some(&self.linked))).unwrap());
        phase_barrier(&self.listener, "selected_final", || {
            fs::write(&self.stalled, b"").unwrap();
        });
    }

    fn expect_a_expired(&mut self) {
        // Advancing a paused clock does not wake the coordinator by itself.
        self.send(&modern(json!("wake"), "tools/list", json!({})));
        let mut replies = [self.reply(), self.reply()];
        replies.sort_by_key(|reply| reply["id"].as_str().unwrap().to_owned());
        let [a, wake] = replies;
        assert_eq!(a["id"], "A", "{a}");
        tool(&a, Some("deadline_exceeded"), true);
        assert_eq!(wake["id"], "wake", "{wake}");
        assert!(wake["result"]["tools"].is_array(), "{wake}");
    }

    fn finish(&mut self) {
        self.client
            .take()
            .unwrap()
            .shutdown(std::net::Shutdown::Both)
            .unwrap();
        self.session.take().unwrap().join().unwrap().unwrap();
    }
}

impl Drop for FinalRecheckFixture {
    fn drop(&mut self) {
        if let Some(gate) = &self.read_gate {
            gate.open();
        }
        let _ = fs::remove_file(&self.stalled);
        if let Some(client) = &self.client {
            let _ = client.shutdown(std::net::Shutdown::Both);
        }
        if let Some(session) = self.session.take() {
            let _ = session.join();
        }
    }
}

/// #195 review: A expires at its own deadline even while its unavailable
/// final check remains parked. No host-time response-speed bound is needed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_persistently_unavailable_final_check_is_decided_by_its_deadline() {
    let temp = tempfile::tempdir().unwrap();
    let mut fixture = FinalRecheckFixture::new(temp.path()).await;
    fixture.start_a();
    let listener = fixture.listener.try_clone().unwrap();
    phase_barrier(&listener, "final_recheck", || {
        fixture.advance(trellis::mcp::CALL_DEADLINE);
        fixture.expect_a_expired();
    });
    fixture.finish();
}

/// #195 review: B finishes near its own virtual deadline and is answered
/// while A's recheck is still parked, then A expires at its earlier deadline.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_finishing_near_its_deadline_is_not_held_behind_a_recheck() {
    let temp = tempfile::tempdir().unwrap();
    let mut fixture = FinalRecheckFixture::new(temp.path()).await;
    fixture.start_a();
    let listener = fixture.listener.try_clone().unwrap();
    phase_barrier(&listener, "final_recheck", || {
        fixture.advance(Duration::from_millis(100));
        let gate = ReadGate::default();
        fixture.read_gate = Some(gate.clone());
        fixture.launch.set_mcp_read_gate_for_tests(gate.hook());
        fixture.send(&serde_json::from_slice(&explore_frame(json!("B"), None)).unwrap());
        gate.await_held(1);
        // A expires at +5000 ms; B, accepted at +100 ms, at +5100 ms.
        fixture.advance(Duration::from_millis(4800));
        gate.open();
        let b = fixture.reply();
        assert_eq!(b["id"], "B", "{b}");
        tool(&b, None, true);
        fixture.advance(Duration::from_millis(100));
        fixture.expect_a_expired();
    });
    fixture.finish();
}

/// #195 re-review: no call's send decision waits on another call's final
/// identity lookup. B is accepted first and its worker held; A, accepted just
/// after, has its final check stalled by Git and held at `hold_stage`. Only
/// then is B's worker released, while A stays held. A check run on the
/// coordinator would keep B's decision behind A's held check, past B's
/// deadline; B must be answered with its result, and A is `deadline_exceeded`
/// at its own deadline. The overlap is ordered by hooks, not host time (#197).
fn earlier_call_is_decided_while_a_later_final_check_stalls(hold_stage: &'static str) {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{Sender, channel};
    use std::sync::{Arc, Mutex};
    type Pause = (Sender<()>, Receiver<()>);
    let temp = tempfile::tempdir().unwrap();
    let (main, linked) = git_linked_fixture(temp.path());
    let stalled = temp.path().join("stall-git");
    let path = stalling_git_path(temp.path(), &stalled, false, (&main, &linked));
    let objects = main.join(".git/objects");
    let socket = temp.path().join("phase.sock");
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    // Each pause reports its arrival and waits for its own release.
    let (b_arrived, b_held) = channel();
    let (release_b, b_gate) = channel();
    let (a_arrived, a_held) = channel();
    let (release_a, a_gate) = channel();
    let pauses: Arc<Mutex<(Option<Pause>, Option<Pause>)>> = Arc::new(Mutex::new((
        Some((b_arrived, b_gate)),
        Some((a_arrived, a_gate)),
    )));
    // Armed once the warm-up calls are answered: B's is the next call worker.
    let armed = Arc::new(AtomicBool::new(false));
    let (flag, arm) = (stalled.clone(), armed.clone());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let (pauses, flag, arm) = (pauses.clone(), flag.clone(), arm.clone());
            std::thread::spawn(move || {
                let mut stage = String::new();
                BufReader::new(stream.try_clone().unwrap())
                    .read_line(&mut stage)
                    .unwrap();
                let stage = stage.trim_end();
                let pause = if !arm.load(Ordering::Acquire) {
                    None
                } else if stage == "call_worker" {
                    pauses.lock().unwrap().0.take()
                } else {
                    if stage == "selected_final" {
                        fs::write(&flag, b"").unwrap();
                    }
                    (stage == hold_stage)
                        .then(|| pauses.lock().unwrap().1.take())
                        .flatten()
                };
                if let Some((arrived, gate)) = pause {
                    arrived.send(()).unwrap();
                    let _ = gate.recv();
                }
                let _ = stream.write_all(b"x");
            });
        }
    });
    let mut peer = Peer::start_with_phase_env(
        Some(&main),
        Some(("call_worker,selected_final,final_recheck", &socket)),
        &[
            ("PATH", path.as_os_str()),
            ("GIT_OBJECT_DIRECTORY", objects.as_os_str()),
            ("TRELLIS_TEST_MCP_RELAY_DEADLINE_MS", "10000".as_ref()),
        ],
    );
    explored(&mut peer, false, json!(0), None);
    // The warm-up's selection runs Git lookups that are each bounded in wall
    // time, so on a loaded host it can answer the contract's retryable
    // `unavailable` (#973). Like any client, the warm-up asks again.
    let backstop = std::time::Instant::now() + trellis::testing::HANG_BACKSTOP;
    let warm = loop {
        let warm =
            peer.ask(serde_json::from_slice(&explore_frame(json!(1), Some(&linked))).unwrap());
        let error = &warm["result"]["structuredContent"]["error"];
        let again = error["code"] == "index_not_ready"
            || (error["code"] == "workspace_selection_failed" && error["reason"] == "unavailable");
        if !again || std::time::Instant::now() >= backstop {
            break warm;
        }
    };
    tool(&warm, None, true);
    armed.store(true, Ordering::Release);
    peer.send_raw(&explore_frame(json!("B"), None));
    b_held
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .expect("B's worker never started");
    peer.send_raw(&explore_frame(json!("A"), Some(&linked)));
    a_held
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .unwrap_or_else(|_| panic!("A's final check never reached {hold_stage}"));
    release_b.send(()).unwrap();
    // A stays held: its decision can come only from its own deadline.
    let first = peer.reply();
    let second = peer.reply();
    release_a.send(()).unwrap();
    let _ = fs::remove_file(&stalled);
    let (b, a) = if first["id"] == "B" {
        (first, second)
    } else {
        (second, first)
    };
    assert_eq!((b["id"].as_str(), a["id"].as_str()), (Some("B"), Some("A")));
    tool(&b, None, true);
    tool(&a, Some("deadline_exceeded"), true);
    peer.assert_success("trellis mcp");
}

#[test]
fn an_earlier_call_is_decided_while_a_later_recheck_stalls() {
    earlier_call_is_decided_while_a_later_final_check_stalls("final_recheck");
}

#[test]
fn an_earlier_call_is_decided_while_a_later_first_final_check_stalls() {
    earlier_call_is_decided_while_a_later_final_check_stalls("selected_final");
}

const MCP_SELECTED_SEND_PHASE: &str = "selected_call_send";

/// #195 re-review: a selected call's identity is compared again at its send.
/// B's helper finds its checkout intact; the coordinator is then held at B's
/// send (standing in for any blocking work, such as writing to a slow client)
/// while B's root is moved away. B must answer `root_changed`, never the
/// success its earlier check saw.
#[test]
fn a_root_replaced_after_its_final_check_is_root_changed_at_send() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let temp = tempfile::tempdir().unwrap();
    let (main, linked) = git_linked_fixture(temp.path());
    let moved = temp.path().join("moved-linked");
    let socket = temp.path().join("phase.sock");
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let armed = Arc::new(AtomicBool::new(false));
    let (arm, root, away) = (armed.clone(), linked.clone(), moved.clone());
    serve_pauses(&listener, move |stage| {
        if stage == MCP_SELECTED_SEND_PHASE && arm.swap(false, Ordering::AcqRel) {
            fs::rename(&root, &away).unwrap();
        }
        None
    });
    let mut peer =
        Peer::start_with_phase_env(Some(&main), Some((MCP_SELECTED_SEND_PHASE, &socket)), &[]);
    explored(&mut peer, false, json!(0), None);
    explored(&mut peer, false, json!(1), Some(&linked));
    armed.store(true, Ordering::Release);
    let reply =
        peer.ask(serde_json::from_slice(&explore_frame(json!("B"), Some(&linked))).unwrap());
    assert!(moved.exists(), "B's send was never held: {reply}");
    fs::rename(&moved, &linked).unwrap();
    tool(&reply, Some("root_changed"), true);
    assert_eq!(
        reply["result"]["structuredContent"]["workspace"],
        json!(linked)
    );
    peer.assert_success("trellis mcp");
}

#[test]
fn a_selection_failure_does_not_reach_the_selected_send_phase() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let temp = tempfile::tempdir().unwrap();
    let (main, linked) = git_linked_fixture(temp.path());
    let missing = temp.path().canonicalize().unwrap().join("missing-selected");
    let moved = temp.path().join("moved-linked");
    let socket = temp.path().join("phase.sock");
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let armed = Arc::new(AtomicBool::new(false));
    let (arm, root, away) = (armed.clone(), linked.clone(), moved.clone());
    serve_pauses(&listener, move |stage| {
        if stage == MCP_SELECTED_SEND_PHASE && arm.swap(false, Ordering::AcqRel) {
            fs::rename(&root, &away).unwrap();
        }
        None
    });
    let mut peer =
        Peer::start_with_phase_env(Some(&main), Some((MCP_SELECTED_SEND_PHASE, &socket)), &[]);
    explored(&mut peer, false, json!(0), None);
    armed.store(true, Ordering::Release);
    let reply = peer.ask(serde_json::from_slice(&explore_frame(json!(2), Some(&missing))).unwrap());
    exact_selection_failure(&reply, 2, "unavailable", &missing);
    assert!(
        !moved.exists(),
        "a preselection failure reached the selected send phase: {reply}"
    );
    assert!(linked.exists(), "the live rename target was moved: {reply}");
    peer.assert_success("trellis mcp");
}

#[test]
fn an_unreadable_common_dir_at_send_is_retried_not_root_changed() {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let temp = tempfile::tempdir().unwrap();
    let (main, linked) = git_linked_fixture(temp.path());
    let common = main.join(".git");
    let socket = temp.path().join("phase.sock");
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let (armed, faulted, rechecked) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    );
    let (arm, fault, recheck, dir) = (
        armed.clone(),
        faulted.clone(),
        rechecked.clone(),
        common.clone(),
    );
    serve_pauses(&listener, move |stage| {
        // B's send-time stat of its common Git directory fails with EACCES,
        // an I/O error that proves nothing; its retried lookup then succeeds.
        if stage == "call_send" && arm.swap(false, Ordering::AcqRel) {
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o000)).unwrap();
            fault.store(
                fs::metadata(dir.join("HEAD"))
                    .is_err_and(|error| error.kind() == std::io::ErrorKind::PermissionDenied),
                Ordering::Release,
            );
        } else if stage == "final_recheck" && fault.load(Ordering::Acquire) {
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
            recheck.store(true, Ordering::Release);
        }
        None
    });
    let mut peer =
        Peer::start_with_phase_env(Some(&main), Some(("call_send,final_recheck", &socket)), &[]);
    explored(&mut peer, false, json!(0), None);
    explored(&mut peer, false, json!(1), Some(&linked));
    armed.store(true, Ordering::Release);
    let reply =
        peer.ask(serde_json::from_slice(&explore_frame(json!("B"), Some(&linked))).unwrap());
    fs::set_permissions(&common, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(
        faulted.load(Ordering::Acquire),
        "the fault was not injected (running as root?): {reply}"
    );
    assert!(
        rechecked.load(Ordering::Acquire),
        "B was never rechecked: {reply}"
    );
    tool(&reply, None, true);
    peer.assert_success("trellis mcp");
}

#[test]
fn capacity_witness_final_drift_refuses_stale_capacity_attribution() {
    let temp = tempfile::tempdir().unwrap();
    let (main, first) = git_linked_fixture(temp.path());
    let mut linked = vec![first];
    for index in 1..=63 {
        let path = temp.path().join(format!("linked-{index}"));
        git_selection(
            &main,
            &[
                "worktree",
                "add",
                "--quiet",
                "--detach",
                path.to_str().unwrap(),
                "HEAD",
            ],
        );
        linked.push(path.canonicalize().unwrap());
    }
    let socket = temp.path().join("phase.sock");
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    // Each selection takes a slot. No checkout indexes: this is about the slots (#2083).
    let mut peer = Peer::start_with_phase_env(
        Some(&main),
        Some(("capacity_final", &socket)),
        &[(
            "TRELLIS_TEST_DAEMON_STARTUP_FAIL",
            std::ffi::OsStr::new("1"),
        )],
    );
    for (index, path) in linked.iter().take(63).enumerate() {
        let reply = peer.ask(call(
            false,
            json!(index),
            "trellis_search",
            json!({"schemaVersion":1,"query":"capacity","workspace":path}),
        ));
        // The second code once its startup has failed five times.
        let code = &reply["result"]["structuredContent"]["error"]["code"];
        assert!(
            code == "index_not_ready" || code == "store_unavailable",
            "{reply}"
        );
        assert_eq!(
            reply["result"]["structuredContent"]["workspace"],
            json!(path)
        );
    }
    let denied = &linked[63];
    peer.send_raw(
        serde_json::to_string(&explore_in(false, json!(64), Some(denied)))
            .unwrap()
            .as_bytes(),
    );
    let marker = linked_marker(denied);
    phase_barrier(&listener, "capacity_final", || {
        fs::remove_file(&marker).unwrap()
    });
    let reply = peer.reply();
    tool(&reply, Some("root_changed"), true);
    assert_eq!(
        reply["result"]["structuredContent"]["workspace"],
        json!(denied)
    );
    assert_eq!(reply["result"]["structuredContent"]["catchingUp"], true);
    assert_eq!(
        reply["result"]["structuredContent"]["error"]["currentBasis"],
        Value::Null
    );
    peer.assert_success("trellis mcp");
}

/// One bounded, read-only causal event per private fixture socket connection.
async fn next_causal_event(
    listener: &tokio::net::UnixListener,
    deadline: tokio::time::Instant,
) -> Value {
    use tokio::io::AsyncReadExt;
    let (socket, _) = tokio::time::timeout_at(deadline, listener.accept())
        .await
        .expect("daemon did not emit a causal startup/watch witness")
        .unwrap();
    let mut bytes = Vec::new();
    tokio::time::timeout_at(deadline, socket.take(513).read_to_end(&mut bytes))
        .await
        .expect("incomplete causal witness")
        .unwrap();
    assert!(
        !bytes.is_empty() && bytes.len() <= 512,
        "invalid causal witness size"
    );
    serde_json::from_slice(&bytes).expect("causal witness must be JSON")
}

/// Generation comparisons are valid only within one owner and watcher epoch.
#[derive(Default)]
struct CausalReadiness {
    stream_id: Option<String>,
    stream_seq: u64,
    lineage_ordinal: Option<u64>,
    lineage: Option<(String, String)>,
    h_ready: bool,
    acked: Option<u64>,
    minimum_request_seq: u64,
    pending: Option<u64>,
    announced_generations: std::collections::HashSet<u64>,
}

fn causal_lineage(event: &Value) -> (String, String) {
    let field = |name| {
        let value = event[name].as_str().expect("missing causal lineage UUID");
        uuid::Uuid::parse_str(value).expect("invalid causal lineage UUID");
        value.to_owned()
    };
    (field("ownerIncarnation"), field("watchEpoch"))
}

impl CausalReadiness {
    /// Return false for a sequenced but causally retired lineage. Never let an
    /// old epoch's late connection reset a newer owner/watch witness.
    fn observe(&mut self, event: &Value, published: &Value) -> bool {
        let stream_id = event["streamId"].as_str().expect("witness stream ID");
        uuid::Uuid::parse_str(stream_id).expect("invalid witness stream ID");
        if let Some(first) = &self.stream_id {
            assert_eq!(
                stream_id, first,
                "another daemon emitted into this witness stream"
            );
        } else {
            self.stream_id = Some(stream_id.to_owned());
        }
        let sequence = event["streamSeq"]
            .as_u64()
            .expect("witness stream sequence");
        assert_eq!(
            sequence,
            self.stream_seq + 1,
            "lost, duplicate, or reordered causal event"
        );
        self.stream_seq = sequence;
        // Transport failure invalidates the whole stream, even if its last
        // queued record belonged to a now-retired watcher epoch.
        assert_ne!(
            event["kind"], "ERROR",
            "fixture causal witness transport failed: {event}"
        );

        let lineage_ordinal = event["lineageOrdinal"].as_u64().expect("lineage ordinal");
        let lineage = causal_lineage(event);
        match self.lineage_ordinal {
            Some(current) if lineage_ordinal < current => return false,
            Some(current) if lineage_ordinal == current => {
                assert_eq!(
                    self.lineage.as_ref(),
                    Some(&lineage),
                    "lineage ordinal collision"
                );
            }
            _ => {
                self.lineage_ordinal = Some(lineage_ordinal);
                self.lineage = Some(lineage);
                self.h_ready = false;
                self.acked = None;
                self.pending = None;
                self.announced_generations.clear();
            }
        }
        match event["kind"].as_str().expect("witness kind") {
            "H_READY" => {
                assert!(
                    event["pin"].is_object(),
                    "H requires its own publication pin"
                );
                self.h_ready = true;
            }
            "WATCH_PENDING" => {
                let generation = event["watchGeneration"].as_u64().expect("watch generation");
                self.announced_generations.insert(generation);
                self.pending = Some(
                    self.pending
                        .map_or(generation, |prior| prior.max(generation)),
                );
            }
            "ERROR" => panic!("fixture causal witness transport failed: {event}"),
            "WATCH_ACK" => {
                assert_eq!(event["queueEmpty"], true, "ACK requires an empty FIFO");
                let generation = event["watchGeneration"].as_u64().expect("watch generation");
                assert!(
                    self.announced_generations.contains(&generation),
                    "ACK without same-lineage WATCH_PENDING for its generation"
                );
                // CLI row completion is not startup/watch settlement. Earlier startup reconciliation ACKs
                // may be observed, but only the accepted CLI pin binds this ACK.
                let request_seq = event["requestSeq"].as_u64().expect("ACK request sequence");
                if event["pin"] == *published && request_seq >= self.minimum_request_seq {
                    self.acked = Some(self.acked.map_or(generation, |prior| prior.max(generation)));
                }
            }
            kind => panic!("unknown causal witness: {kind}"),
        }
        true
    }

    fn settled(&self) -> bool {
        self.h_ready
            && self
                .acked
                .is_some_and(|ack| self.pending.is_some_and(|hint| ack >= hint))
    }
}

/// H publication and a same-lineage, empty watch ACK settle this golden
/// checkout. The observed H pin is a causal witness, not a copied tool reply.
async fn await_settled_golden_h(listener: &tokio::net::UnixListener, root_key: &str) -> Value {
    let deadline = tokio::time::Instant::now() + trellis::testing::HANG_BACKSTOP;
    let mut events = Vec::new();
    let mut published_pin: Option<Value> = None;
    let mut readiness = CausalReadiness::default();
    for _ in 0..24 {
        let event = next_causal_event(listener, deadline).await;
        assert_eq!(event["rootKey"], root_key, "foreign causal witness");
        if event["kind"] == "H_READY" {
            let pin = &event["pin"];
            uuid::Uuid::parse_str(pin["indexGeneration"].as_str().expect("H generation"))
                .expect("valid H generation UUID");
            assert!(
                pin["indexRevision"]
                    .as_u64()
                    .is_some_and(|revision| revision > 0)
            );
            if let Some(first) = &published_pin {
                assert_eq!(pin, first, "golden pin changed without a fixture edit");
            } else {
                published_pin = Some(pin.clone());
            }
        }
        events.push(event);
        if let Some(pin) = &published_pin {
            for event in events.drain(..) {
                readiness.observe(&event, pin);
            }
            if readiness.settled() {
                return pin.clone();
            }
        }
    }
    panic!("golden H/watch settlement exceeded causal transition budget");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn catching_up_reports_pending_work_then_witnessed_readiness_on_same_checkout() {
    let temp = tempfile::tempdir().unwrap();
    let root = checkout(temp.path());
    // Held until the first answer is in, or this empty checkout could be indexed before it.
    let startup = DaemonStartupHold::bind(temp.path());
    let (mut peer, witness) = Peer::start_with_causal_witness_env(
        Some(&root),
        &[(
            "TRELLIS_TEST_DAEMON_STARTUP_SOCKET",
            startup.path.as_os_str(),
        )],
    );
    let first = peer.ask(explore_in(false, json!(1), None));
    startup.release();
    tool(&first, Some("index_not_ready"), true);
    // This first true means pending work; without a phase witness it does not
    // distinguish mandatory startup reconciliation from a queued watcher hint.
    assert_eq!(first["result"]["structuredContent"]["catchingUp"], true);
    let error = &first["result"]["structuredContent"]["error"];
    assert!(error["currentBasis"].is_null());
    assert_eq!(error["indexState"], "indexing");
    let root_key = trellis::store::topology::WorkspaceIdentity::discover(Some(&root), &root)
        .unwrap()
        .root_key;
    let home = peer._home.path().to_path_buf();
    let mut command = trellis::testing::owned(Command::new(env!("CARGO_BIN_EXE_trellis")));
    command
        .arg("index")
        .arg("--workspace")
        .arg(&root)
        .env("HOME", &home)
        .env("XDG_CACHE_HOME", home.join("cache"))
        .env("XDG_DATA_HOME", home.join("data"));
    let indexed = bounded_output(command);
    crate::child::assert_cli_success(&indexed, "index");
    let cli: Value = serde_json::from_slice(&indexed.stdout).expect("CLI index response");
    let published = &cli["publishedRevision"];
    assert!(published["indexGeneration"].is_string());
    assert!(published["indexRevision"].is_u64());

    // A completed CLI queue row pins a publication, not the daemon's mandatory
    // startup reconciliation or its watcher inventory. The same Peer must keep its launch selection,
    // but a second tool call may still report catchingUp=true.
    let second = peer.ask(explore_in(false, json!(2), None));
    tool(&second, None, true);
    let selected = &first["result"]["structuredContent"]["workspace"];
    assert_eq!(
        &second["result"]["structuredContent"]["workspace"],
        selected
    );
    let described = &second["result"]["structuredContent"];
    assert_eq!(
        explore_rows(&second, "workspace_status")[0]["indexState"],
        "ready"
    );
    assert_eq!(described["basis"], *published);
    assert_eq!(
        explore_languages(&second),
        ["java", "javascript", "python", "rust", "typescript"]
    );
    assert_ne!(described["partial"], true);

    // Future opt-in daemon hooks send one bounded JSON record per connection:
    // {kind,rootKey,streamId,streamSeq,lineageOrdinal,ownerIncarnation,
    //  watchEpoch,pin,watchGeneration,queueEmpty}. A single FIFO writer sends
    // one complete event per connection. Any missing/duplicate sequence fails.
    // H_READY follows verified owner installation AND phase Ready/startup reconciliation=false.
    // WATCH_ACK follows full inventory acknowledgment with no unfinished FIFO.
    // WATCH_PENDING is
    // emitted for a later accepted hint, so an ACK is never a future quiet lease.
    // The socket is read-only, private to HOME, and does not address a PID.
    let deadline = tokio::time::Instant::now() + trellis::testing::HANG_BACKSTOP;
    let mut events = Vec::new();
    // This fixture submits exactly one FIFO request. An earlier same-pin
    // startup ACK cannot certify the public status after that no-op completes.
    let mut readiness = CausalReadiness {
        minimum_request_seq: 1,
        ..Default::default()
    };
    let mut next_event = async || {
        assert!(
            events.len() < 24,
            "causal witness transition budget exhausted"
        );
        println!("waiting for causal witness; CLI pin={published}; events={events:?}");
        let event = next_causal_event(&witness, deadline).await;
        assert_eq!(event["rootKey"], root_key, "foreign causal witness");
        events.push(event.clone());
        event
    };
    // startup reconciliation and ACK must be from the SAME verified owner and watch epoch. If a
    // successor takes over, discard the former generation and require new startup reconciliation.
    while !readiness.settled() {
        readiness.observe(&next_event().await, published);
    }

    // One CLI index is the only Q submission in this private fixture. There
    // are no other clients or fixture edits, and 15 seconds is below the 60s
    // periodic inventory interval. If another FIFO row unexpectedly appears,
    // the lack of a watcher witness must fail, not be called a watcher hint.
    // A genuine new hint after ACK can make true legitimate. Retry only after
    // witnessing that generation's ACK; never poll catchingUp or infer false.
    for id in 3..=5 {
        let reply = peer.ask(explore_in(false, json!(id), None));
        tool(&reply, None, true);
        let data = &reply["result"]["structuredContent"];
        assert_eq!(&data["workspace"], selected);
        if data["catchingUp"] != true {
            peer.assert_success("trellis mcp");
            return;
        }
        assert!(
            id < 5,
            "new watcher hints exceeded the bounded transition budget"
        );
        let prior_ordinal = readiness
            .lineage_ordinal
            .expect("correlated startup reconciliation/ACK lineage");
        let prior_ack = readiness.acked.expect("CLI-pinned watcher ACK");
        let mut witnessed_later = false;
        loop {
            let event = next_event().await;
            let ordinal = event["lineageOrdinal"].as_u64().expect("lineage ordinal");
            let later_hint = ordinal == prior_ordinal
                && event["kind"] == "WATCH_PENDING"
                && event["watchGeneration"].as_u64().expect("watch generation") > prior_ack;
            let current = readiness.observe(&event, published);
            // Old-epoch deliveries still consume streamSeq but cannot replace
            // a newer startup reconciliation witness or count as a new reason to retry.
            if current && (ordinal > prior_ordinal || later_hint) {
                witnessed_later = true;
            }
            if witnessed_later && readiness.settled() {
                break;
            }
        }
    }
    unreachable!("bounded tool calls return or fail")
}

/// Drive a real same-owner selected-options change through the daemon FIFO.
/// The fresh H_READY is a Ready snapshot for the replacement watcher; it does
/// not claim that mandatory startup reconciliation reran when the accepted CLI index changed inputs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn selected_options_replacement_reissues_ready_for_new_watch_epoch() {
    let temp = tempfile::tempdir().unwrap();
    let root = checkout(temp.path());
    let (mut peer, listener) = Peer::start_with_causal_witness(Some(&root));
    let selected = explored(&mut peer, false, json!(1), None);
    let root_key = trellis::store::topology::WorkspaceIdentity::discover(Some(&root), &root)
        .unwrap()
        .root_key;
    let home = peer._home.path().to_path_buf();
    let index = |size: Option<u64>| {
        let mut command = trellis::testing::owned(Command::new(env!("CARGO_BIN_EXE_trellis")));
        command
            .arg("index")
            .arg("--workspace")
            .arg(&root)
            .env("HOME", &home)
            .env("XDG_CACHE_HOME", home.join("cache"))
            .env("XDG_DATA_HOME", home.join("data"));
        if let Some(size) = size {
            command.arg("--max-file-bytes").arg(size.to_string());
        }
        let output = bounded_output(command);
        crate::child::assert_cli_success(&output, "index");
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        result["publishedRevision"].clone()
    };
    let first_pin = index(None);
    let deadline = tokio::time::Instant::now() + trellis::testing::HANG_BACKSTOP;
    let mut state = CausalReadiness::default();
    let mut records = 0;
    while !state.settled() {
        records += 1;
        assert!(records <= 24, "initial watcher witness event budget");
        let event = next_causal_event(&listener, deadline).await;
        assert_eq!(event["rootKey"], root_key);
        state.observe(&event, &first_pin);
    }
    let original = state.lineage.clone().unwrap();
    let original_ordinal = state.lineage_ordinal.unwrap();
    let next_pin = index(Some(4096));
    assert_eq!(next_pin["indexGeneration"], first_pin["indexGeneration"]);
    // The CLI's published pin alone does not prove its selected option reached
    // the store. Inspect this fixture's sole index.db read-only immediately
    // after completion, before consuming the replacement watcher events.
    let mut dirs = vec![home.clone()];
    let mut index_db = None;
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.file_name().is_some_and(|name| name == "index.db") {
                assert!(
                    index_db.replace(path).is_none(),
                    "fixture has multiple indexes"
                );
            } else if path.is_dir() {
                dirs.push(path);
            }
        }
    }
    let db = rusqlite::Connection::open_with_flags(
        index_db.expect("selected index.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let options: String = db
        .query_row(
            "SELECT reconcile_options FROM index_metadata WHERE singleton=1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let options: Value = serde_json::from_str(&options).unwrap();
    assert_eq!(options["maxFileBytes"], 4096);
    drop(db);
    let deadline = tokio::time::Instant::now() + trellis::testing::HANG_BACKSTOP;
    let mut observed = std::collections::HashSet::new();
    while !state.settled() || state.lineage_ordinal == Some(original_ordinal) {
        records += 1;
        assert!(records <= 24, "replacement watcher witness event budget");
        let event = next_causal_event(&listener, deadline).await;
        assert_eq!(event["rootKey"], root_key);
        let ordinal = event["lineageOrdinal"].as_u64().unwrap();
        let lineage = causal_lineage(&event);
        if ordinal > original_ordinal {
            assert_eq!(
                lineage.0, original.0,
                "option changes retain the same startup reconciliation owner"
            );
            assert_ne!(
                lineage.1, original.1,
                "replacement must mint a new watch epoch"
            );
            observed.insert(event["kind"].as_str().unwrap().to_owned());
        }
        state.observe(&event, &next_pin);
    }
    assert!(
        observed.contains("H_READY"),
        "new epoch needs its own startup reconciliation-ready snapshot"
    );
    assert!(
        observed.contains("WATCH_PENDING"),
        "new watcher needs a full wake"
    );
    assert!(
        observed.contains("WATCH_ACK"),
        "new watcher must acknowledge the full wake"
    );
    let final_reply = explored(&mut peer, false, json!(2), None);
    assert_eq!(
        final_reply["result"]["structuredContent"]["workspace"],
        selected["result"]["structuredContent"]["workspace"]
    );
    peer.assert_success("trellis mcp");
}

/// Synthetic event ordering checks the fixture collector without a daemon.
/// Explicit event fields keep each source/epoch transition visible at the call site.
#[allow(clippy::too_many_arguments)]
fn causal_fixture_event(
    stream: uuid::Uuid,
    seq: u64,
    ordinal: u64,
    owner: uuid::Uuid,
    epoch: uuid::Uuid,
    kind: &str,
    pin: &Value,
    generation: u64,
) -> Value {
    json!({"kind":kind,"rootKey":"fixture","streamId":stream.to_string(),
      "streamSeq":seq,"lineageOrdinal":ordinal,
      "ownerIncarnation":owner.to_string(),"watchEpoch":epoch.to_string(),"pin":pin,
      "watchGeneration":generation,"queueEmpty":kind == "WATCH_ACK","requestSeq":0})
}

#[test]
fn causal_readiness_requires_post_request_ack_even_at_unchanged_pin() {
    let stream = uuid::Uuid::new_v4();
    let owner = uuid::Uuid::new_v4();
    let epoch = uuid::Uuid::new_v4();
    let pin = json!({"indexGeneration":uuid::Uuid::new_v4().to_string(),"indexRevision":1});
    let mut state = CausalReadiness {
        minimum_request_seq: 1,
        ..Default::default()
    };
    for (seq, kind) in [(1, "WATCH_PENDING"), (2, "H_READY"), (3, "WATCH_ACK")] {
        state.observe(
            &causal_fixture_event(stream, seq, 1, owner, epoch, kind, &pin, 1),
            &pin,
        );
    }
    assert!(!state.settled(), "startup ACK predates the queued no-op");
    let mut completed = causal_fixture_event(stream, 4, 1, owner, epoch, "WATCH_ACK", &pin, 1);
    completed["requestSeq"] = json!(1);
    state.observe(&completed, &pin);
    assert!(state.settled(), "same-generation post-request ACK settles");
}

#[test]
fn causal_witness_ignores_late_retired_epoch_and_requires_successor_startup() {
    let stream = uuid::Uuid::new_v4();
    let owner = uuid::Uuid::new_v4();
    let old = uuid::Uuid::new_v4();
    let next = uuid::Uuid::new_v4();
    let pin = json!({"indexGeneration":uuid::Uuid::new_v4().to_string(),"indexRevision":3});
    let mut state = CausalReadiness::default();
    assert!(state.observe(
        &causal_fixture_event(stream, 1, 1, owner, old, "WATCH_PENDING", &pin, 1),
        &pin
    ));
    assert!(state.observe(
        &causal_fixture_event(stream, 2, 1, owner, old, "H_READY", &pin, 1),
        &pin
    ));
    assert!(state.observe(
        &causal_fixture_event(stream, 3, 1, owner, old, "WATCH_ACK", &pin, 1),
        &pin
    ));
    assert!(state.settled());
    assert!(state.observe(
        &causal_fixture_event(stream, 4, 2, owner, next, "WATCH_PENDING", &pin, 1),
        &pin
    ));
    assert!(!state.settled());
    // An old epoch arrives after the new event. It consumes the stream sequence
    // but cannot reset the new epoch or certify readiness with stale startup reconciliation/ACK.
    assert!(!state.observe(
        &causal_fixture_event(stream, 5, 1, owner, old, "WATCH_ACK", &pin, 2),
        &pin
    ));
    assert_eq!(state.lineage_ordinal, Some(2));
    assert!(state.observe(
        &causal_fixture_event(stream, 6, 2, owner, next, "WATCH_ACK", &pin, 1),
        &pin
    ));
    assert!(
        !state.settled(),
        "ACK without successor startup reconciliation is insufficient"
    );
    assert!(state.observe(
        &causal_fixture_event(stream, 7, 2, owner, next, "H_READY", &pin, 1),
        &pin
    ));
    assert!(state.settled());
    assert!(state.observe(
        &causal_fixture_event(stream, 8, 2, owner, next, "WATCH_PENDING", &pin, 2),
        &pin
    ));
    assert!(!state.settled(), "post-ACK hint reopens catching up");
    assert!(state.observe(
        &causal_fixture_event(stream, 9, 2, owner, next, "WATCH_ACK", &pin, 2),
        &pin
    ));
    assert!(state.settled());
}

#[test]
fn causal_witness_rejects_ack_without_same_lineage_pending() {
    let stream = uuid::Uuid::new_v4();
    let owner = uuid::Uuid::new_v4();
    let epoch = uuid::Uuid::new_v4();
    let pin = json!({"indexGeneration":uuid::Uuid::new_v4().to_string(),"indexRevision":3});
    let mut state = CausalReadiness::default();
    assert!(state.observe(
        &causal_fixture_event(stream, 1, 1, owner, epoch, "H_READY", &pin, 1),
        &pin
    ));
    assert!(!state.settled());
    let ack_only = causal_fixture_event(stream, 2, 1, owner, epoch, "WATCH_ACK", &pin, 1);
    assert!(
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(
            || state.observe(&ack_only, &pin)
        ))
        .is_err()
    );
    let mut state = CausalReadiness::default();
    assert!(state.observe(
        &causal_fixture_event(stream, 1, 1, owner, epoch, "WATCH_PENDING", &pin, 1),
        &pin
    ));
    let wrong_generation = causal_fixture_event(stream, 2, 1, owner, epoch, "WATCH_ACK", &pin, 2);
    assert!(
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(
            || state.observe(&wrong_generation, &pin)
        ))
        .is_err()
    );
}

#[test]
fn causal_witness_rejects_missing_or_duplicate_stream_event() {
    let stream = uuid::Uuid::new_v4();
    let owner = uuid::Uuid::new_v4();
    let epoch = uuid::Uuid::new_v4();
    let pin = json!({"indexGeneration":uuid::Uuid::new_v4().to_string(),"indexRevision":1});
    let mut state = CausalReadiness::default();
    let first = causal_fixture_event(stream, 1, 1, owner, epoch, "H_READY", &pin, 1);
    assert!(state.observe(&first, &pin));
    let duplicate =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| state.observe(&first, &pin)));
    assert!(duplicate.is_err());
    let mut state = CausalReadiness::default();
    assert!(state.observe(&first, &pin));
    let gap = causal_fixture_event(stream, 3, 1, owner, epoch, "WATCH_ACK", &pin, 1);
    let missing =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| state.observe(&gap, &pin)));
    assert!(missing.is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_reports_actual_degraded_watcher_on_selected_snapshot() {
    use std::os::unix::net::UnixStream;
    use trellis::daemon::registry::CheckoutRegistry;
    use trellis::store::topology::{TopologyRoots, WorkspaceIdentity};
    let temp = tempfile::tempdir().unwrap();
    let root = checkout(temp.path());
    fs::write(root.join("degraded.js"), "function preserved() {}\n").unwrap();
    let identity = WorkspaceIdentity::discover(Some(&root), &root)
        .unwrap()
        .attach_marker()
        .unwrap();
    let topology =
        TopologyRoots::isolated_for_tests(temp.path().join("cache"), temp.path().join("data"));
    let mut registry = CheckoutRegistry::with_roots(topology);
    registry.attach_launch(31, &identity).unwrap();
    let runtime = registry.activate(&identity.root_key).unwrap();
    tokio::time::timeout(trellis::testing::HANG_BACKSTOP, async {
        loop {
            if let Ok((snapshot, _)) = runtime.evidence_response()
                && snapshot.finish(()).is_ok()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("mandatory startup reconciliation did not publish");
    let scheduler = runtime.browser_scheduler().unwrap();
    tokio::time::timeout(trellis::testing::HANG_BACKSTOP, async {
        loop {
            if scheduler.submit_watch_event_for_tests(Err(notify::Error::generic(
                "degraded watcher fixture",
            ))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("watcher was not installed after H");
    tokio::time::timeout(trellis::testing::HANG_BACKSTOP, async {
        loop {
            if runtime.mcp_watcher_degraded().unwrap_or(false) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("watcher did not observe the error");
    let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
    let (mut client, server) = UnixStream::pair().unwrap();
    client
        .set_read_timeout(Some(trellis::testing::HANG_BACKSTOP))
        .unwrap();
    let daemon_handle = tokio::runtime::Handle::current();
    let session = std::thread::spawn(move || {
        trellis::mcp::run_socket(
            trellis::mcp::OpenedWorkspace::new(identity)
                .with_call_workers_for_tests(Default::default()),
            server,
            registry,
            31,
            daemon_handle,
        )
    });
    writeln!(
        client,
        "{}",
        modern(
            json!(41),
            "tools/call",
            json!({"name":"trellis_explore","arguments":workspace_arguments()})
        )
    )
    .unwrap();
    let mut line = String::new();
    BufReader::new(client.try_clone().unwrap())
        .read_line(&mut line)
        .unwrap();
    let answer: Value = serde_json::from_str(&line).unwrap();
    tool(&answer, None, true);
    let status = explore_rows(&answer, "workspace_status")[0];
    assert_eq!(status["watcherDegraded"], true);
    assert_eq!(status["indexState"], "ready");
    let envelope = &answer["result"]["structuredContent"];
    assert!(envelope["basis"]["indexRevision"].as_u64().unwrap() > 0);
    assert_eq!(explore_languages(&answer).len(), 5);
    drop(client);
    session.join().unwrap().unwrap();
}

/// The call deadline bounds the reply, measured from admission. A selected
/// read still running at the deadline gets `deadline_exceeded` then, from the
/// call's timer, and its late successful result is discarded, never written.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_replies_at_its_deadline_while_the_read_is_still_running() {
    use std::os::unix::net::UnixStream;
    use trellis::daemon::registry::CheckoutRegistry;
    use trellis::store::topology::{TopologyRoots, WorkspaceIdentity};
    let temp = tempfile::tempdir().unwrap();
    let root = checkout(temp.path());
    fs::write(root.join("a.js"), "function slow() {}\n").unwrap();
    let identity = WorkspaceIdentity::discover(Some(&root), &root)
        .unwrap()
        .attach_marker()
        .unwrap();
    let topology =
        TopologyRoots::isolated_for_tests(temp.path().join("cache"), temp.path().join("data"));
    let mut registry = CheckoutRegistry::with_roots(topology);
    registry.attach_launch(34, &identity).unwrap();
    let runtime = registry.activate(&identity.root_key).unwrap();
    tokio::time::timeout(trellis::testing::HANG_BACKSTOP, async {
        loop {
            if let Ok((response, catching_up)) = runtime.evidence_response()
                && response.finish(()).is_ok()
                && !catching_up
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("initial startup reconciliation did not finish");
    // Hold the next selected read once it has started.
    let (entered_tx, entered_rx) = mpsc::sync_channel(1);
    let (release_tx, release_rx) = mpsc::sync_channel::<()>(1);
    runtime.set_mcp_read_hook_for_tests(move || {
        entered_tx.send(()).unwrap();
        // Held until released, or until the test ends and drops the sender:
        // never released by a timer.
        let _ = release_rx.recv();
    });
    let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
    let (mut client, server) = UnixStream::pair().unwrap();
    client
        .set_read_timeout(Some(trellis::testing::HANG_BACKSTOP))
        .unwrap();
    let daemon_handle = tokio::runtime::Handle::current();
    // This test's own worker budget, not the one the binary's other tests share.
    let workers = trellis::mcp::CallWorkersForTests::default();
    let budget = workers.clone();
    let session = std::thread::spawn(move || {
        trellis::mcp::run_socket(
            trellis::mcp::OpenedWorkspace::new(identity)
                .with_call_deadline_for_tests(Duration::from_millis(300))
                .with_call_workers_for_tests(budget),
            server,
            registry,
            34,
            daemon_handle,
        )
    });
    writeln!(
        client,
        "{}",
        modern(
            json!(61),
            "tools/call",
            json!({"name":"trellis_explore","arguments":workspace_arguments()})
        )
    )
    .unwrap();
    entered_rx
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .expect("the selected read never started");
    let mut reader = BufReader::new(client.try_clone().unwrap());
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    // The read is still held, so only the call's timer can have answered.
    let response: Value = serde_json::from_str(&line).unwrap();
    release_tx.send(()).unwrap();
    tool(&response, Some("deadline_exceeded"), true);
    assert_eq!(
        response["result"]["structuredContent"]["error"]["retryable"],
        true
    );
    // The released read now succeeds in the background; its result must not
    // reach the client. Once its worker has exited, the next line on the
    // connection is the next call's reply, not a late result.
    tokio::time::timeout(trellis::testing::HANG_BACKSTOP, async {
        while workers.live() != 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the timed-out worker did not exit");
    writeln!(client, "{}", modern(json!(62), "tools/list", json!({}))).unwrap();
    let mut next = String::new();
    reader.read_line(&mut next).unwrap();
    let next: Value = serde_json::from_str(&next).unwrap();
    assert_eq!(
        next["id"], 62,
        "late result was written after the deadline reply: {next}"
    );
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_reports_published_watcher_health_while_an_inventory_holds_the_watcher() {
    use std::os::unix::net::UnixStream;
    use trellis::daemon::registry::CheckoutRegistry;
    use trellis::store::topology::{TopologyRoots, WorkspaceIdentity};
    let temp = tempfile::tempdir().unwrap();
    let root = checkout(temp.path());
    fs::write(root.join("a.js"), "function held() {}\n").unwrap();
    let identity = WorkspaceIdentity::discover(Some(&root), &root)
        .unwrap()
        .attach_marker()
        .unwrap();
    let topology =
        TopologyRoots::isolated_for_tests(temp.path().join("cache"), temp.path().join("data"));
    let mut registry = CheckoutRegistry::with_roots(topology);
    registry.attach_launch(32, &identity).unwrap();
    let runtime = registry.activate(&identity.root_key).unwrap();
    tokio::time::timeout(trellis::testing::HANG_BACKSTOP, async {
        loop {
            if let Ok((response, catching_up)) = runtime.evidence_response()
                && response.finish(()).is_ok()
                && !catching_up
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("initial startup reconciliation did not finish");
    let scheduler = runtime.browser_scheduler().unwrap();
    let (entered_tx, entered_rx) = mpsc::sync_channel(1);
    let (release_tx, release_rx) = mpsc::sync_channel(1);
    let holder = std::thread::spawn(move || {
        scheduler.hold_worker_step_for_tests(|| {
            entered_tx.send(()).unwrap();
            release_rx
                .recv_timeout(trellis::testing::HANG_BACKSTOP)
                .unwrap();
        })
    });
    entered_rx
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .unwrap();
    let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
    let (mut client, server) = UnixStream::pair().unwrap();
    client
        .set_read_timeout(Some(trellis::testing::HANG_BACKSTOP))
        .unwrap();
    let daemon_handle = tokio::runtime::Handle::current();
    let session = std::thread::spawn(move || {
        trellis::mcp::run_socket(
            trellis::mcp::OpenedWorkspace::new(identity)
                .with_call_workers_for_tests(Default::default()),
            server,
            registry,
            32,
            daemon_handle,
        )
    });
    writeln!(
        client,
        "{}",
        modern(
            json!(42),
            "tools/call",
            json!({"name":"trellis_explore","arguments":workspace_arguments()})
        )
    )
    .unwrap();
    let mut line = String::new();
    BufReader::new(client.try_clone().unwrap())
        .read_line(&mut line)
        .unwrap();
    let response: Value = serde_json::from_str(&line).unwrap();
    // Health is published, not sampled under the watcher lock. Explore
    // answers while the gate is still held, so it never waited for the
    // inventory; success, not a deadline refusal, proves it.
    release_tx.send(()).unwrap();
    tool(&response, None, true);
    assert_eq!(
        explore_rows(&response, "workspace_status")[0]["watcherDegraded"],
        false,
        "{response}"
    );
    holder.join().unwrap();
    drop(client);
    session.join().unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_serves_valid_prior_head_while_startup_reconciliation_is_paused() {
    use std::os::unix::net::UnixStream;
    use trellis::daemon::registry::CheckoutRegistry;
    use trellis::store::topology::{TopologyRoots, WorkspaceIdentity};
    let temp = tempfile::tempdir().unwrap();
    let root = checkout(temp.path());
    fs::write(root.join("prior.js"), "function prior() {}\n").unwrap();
    let identity = WorkspaceIdentity::discover(Some(&root), &root)
        .unwrap()
        .attach_marker()
        .unwrap();
    let topology =
        TopologyRoots::isolated_for_tests(temp.path().join("cache"), temp.path().join("data"));
    let mut registry = CheckoutRegistry::with_roots(topology);
    registry.attach_launch(43, &identity).unwrap();
    let runtime = registry.activate(&identity.root_key).unwrap();
    tokio::time::timeout(trellis::testing::HANG_BACKSTOP, async {
        loop {
            if let Ok((response, catching_up)) = runtime.evidence_response()
                && response.finish(()).is_ok()
                && !catching_up
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("initial startup reconciliation did not finish");
    let (response, _) = runtime.evidence_response().unwrap();
    let prior = response.status().unwrap().revision;
    response.finish(()).unwrap();
    drop(response);
    registry.disconnect(43);
    tokio::time::timeout(trellis::testing::HANG_BACKSTOP, async {
        while !registry.release(&identity.root_key).unwrap() {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("checkout was not released");
    fs::write(root.join("prior.js"), "function later() {}\n").unwrap();
    registry.attach_launch(44, &identity).unwrap();
    let (entered_tx, entered_rx) = mpsc::sync_channel(1);
    let (resume_tx, resume_rx) = mpsc::sync_channel(1);
    let resume_rx = std::sync::Mutex::new(resume_rx);
    registry.set_next_startup_hook_for_tests(std::sync::Arc::new(move || {
        entered_tx.send(()).unwrap();
        resume_rx
            .lock()
            .unwrap()
            .recv_timeout(trellis::testing::HANG_BACKSTOP)
            .unwrap();
    }));
    let _resumed = registry.activate(&identity.root_key).unwrap();
    tokio::time::timeout(trellis::testing::HANG_BACKSTOP, async {
        loop {
            if entered_rx.try_recv().is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("H did not pause");
    let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
    let (mut client, server) = UnixStream::pair().unwrap();
    client
        .set_read_timeout(Some(trellis::testing::HANG_BACKSTOP))
        .unwrap();
    let daemon_handle = tokio::runtime::Handle::current();
    let session = std::thread::spawn(move || {
        trellis::mcp::run_socket(
            trellis::mcp::OpenedWorkspace::new(identity)
                .with_call_workers_for_tests(Default::default()),
            server,
            registry,
            44,
            daemon_handle,
        )
    });
    writeln!(
        client,
        "{}",
        modern(
            json!(45),
            "tools/call",
            json!({"name":"trellis_explore","arguments":workspace_arguments()})
        )
    )
    .unwrap();
    let mut line = String::new();
    BufReader::new(client.try_clone().unwrap())
        .read_line(&mut line)
        .unwrap();
    let answer: Value = serde_json::from_str(&line).unwrap();
    tool(&answer, None, true);
    let envelope = &answer["result"]["structuredContent"];
    assert_eq!(envelope["catchingUp"], true);
    assert_eq!(
        explore_rows(&answer, "workspace_status")[0]["indexState"],
        "ready"
    );
    assert_eq!(
        envelope["basis"],
        json!({
        "indexGeneration":prior.index_generation.to_string(),
        "indexRevision":prior.index_revision})
    );
    assert_eq!(explore_languages(&answer).len(), 5);
    resume_tx.send(()).unwrap();
    drop(client);
    session.join().unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_during_a_cold_startup_reports_indexing() {
    use std::os::unix::net::UnixStream;
    use trellis::daemon::registry::CheckoutRegistry;
    use trellis::store::topology::{TopologyRoots, WorkspaceIdentity};
    let temp = tempfile::tempdir().unwrap();
    let root = checkout(temp.path());
    fs::write(root.join("cold.js"), "function cold() {}\n").unwrap();
    let identity = WorkspaceIdentity::discover(Some(&root), &root)
        .unwrap()
        .attach_marker()
        .unwrap();
    let topology =
        TopologyRoots::isolated_for_tests(temp.path().join("cache"), temp.path().join("data"));
    let mut registry = CheckoutRegistry::with_roots(topology);
    registry.attach_launch(46, &identity).unwrap();
    let (entered_tx, entered_rx) = mpsc::sync_channel(1);
    let (resume_tx, resume_rx) = mpsc::sync_channel(1);
    let resume_rx = std::sync::Mutex::new(resume_rx);
    registry.set_next_startup_hook_for_tests(std::sync::Arc::new(move || {
        entered_tx.send(()).unwrap();
        resume_rx
            .lock()
            .unwrap()
            .recv_timeout(trellis::testing::HANG_BACKSTOP)
            .unwrap();
    }));
    let _runtime = registry.activate(&identity.root_key).unwrap();
    tokio::time::timeout(trellis::testing::HANG_BACKSTOP, async {
        loop {
            if entered_rx.try_recv().is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("initial startup reconciliation did not pause");
    let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
    let (mut client, server) = UnixStream::pair().unwrap();
    client
        .set_read_timeout(Some(trellis::testing::HANG_BACKSTOP))
        .unwrap();
    let daemon_handle = tokio::runtime::Handle::current();
    let session = std::thread::spawn(move || {
        trellis::mcp::run_socket(
            trellis::mcp::OpenedWorkspace::new(identity)
                .with_call_workers_for_tests(Default::default()),
            server,
            registry,
            46,
            daemon_handle,
        )
    });
    writeln!(
        client,
        "{}",
        modern(
            json!(47),
            "tools/call",
            json!({"name":"trellis_explore","arguments":workspace_arguments()})
        )
    )
    .unwrap();
    let mut line = String::new();
    BufReader::new(client.try_clone().unwrap())
        .read_line(&mut line)
        .unwrap();
    let answer: Value = serde_json::from_str(&line).unwrap();
    // `indexing`, with `progress`, and no evidence.
    exact_tool(&answer, Some("index_not_ready"), true);
    assert!(
        answer["result"]["structuredContent"]["error"]
            .get("progress")
            .is_some()
    );
    resume_tx.send(()).unwrap();
    drop(client);
    session.join().unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn obsolete_cold_index_recovers_over_mcp_without_explicit_options_or_fifo() {
    use trellis::daemon::registry::CheckoutRegistry;
    use trellis::store::{
        Store,
        topology::{TopologyRoots, WorkspaceIdentity},
    };
    let temp = tempfile::tempdir().unwrap();
    let root = checkout(temp.path());
    fs::write(root.join("a.js"), "function UpgradeTarget() {}\n").unwrap();
    let identity = WorkspaceIdentity::discover(Some(&root), &root)
        .unwrap()
        .attach_marker()
        .unwrap();
    let topology =
        TopologyRoots::isolated_for_tests(temp.path().join("cache"), temp.path().join("data"));
    let store = trellis::testing::retry_admission(|| Store::open_for_tests(temp.path(), &root));
    store.mcp_prepare_virgin_queue_for_tests().unwrap();
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (graph, native, capture) = trellis::indexer::index_workspace_bundle(
        &trellis::indexer::IndexOptions::new(root.clone()),
        store.root_id(),
        &cancel,
        |_| {},
    )
    .unwrap();
    let writer = store.publication_for_tests().unwrap();
    let original = store
        .publish_native(
            &graph,
            &capture,
            &native,
            &writer,
            store.index_baseline().unwrap(),
            &cancel,
        )
        .unwrap();
    assert!(store.earliest_unfinished_request().unwrap().is_none());
    drop(writer);
    drop(store);
    // No live SQLite handle remains while changing the stored format marker.
    let db = rusqlite::Connection::open(topology.index_db(&identity)).unwrap();
    db.execute_batch(
        "PRAGMA ignore_check_constraints=ON; UPDATE index_metadata SET schema_version=7;",
    )
    .unwrap();
    drop(db);

    let mut registry = CheckoutRegistry::with_roots(topology);
    registry.attach_launch(1930, &identity).unwrap();
    let (entered_tx, entered_rx) = mpsc::sync_channel(1);
    let (resume_tx, resume_rx) = mpsc::sync_channel(1);
    let resume_rx = std::sync::Mutex::new(resume_rx);
    registry.set_next_startup_hook_for_tests(std::sync::Arc::new(move || {
        entered_tx.send(()).unwrap();
        resume_rx
            .lock()
            .unwrap()
            .recv_timeout(trellis::testing::HANG_BACKSTOP)
            .unwrap();
    }));
    let runtime = registry.activate(&identity.root_key).unwrap();
    tokio::task::spawn_blocking(move || {
        entered_rx
            .recv_timeout(trellis::testing::HANG_BACKSTOP)
            .unwrap()
    })
    .await
    .unwrap();
    let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
    let (mut client, mut reader, session) = socket_session(&identity, &registry, 1930, None);
    writeln!(client, "{}", modern(json!(1931), "tools/call", json!({
        "name":"trellis_search", "arguments":{"schemaVersion":1,"query":"UpgradeTarget","match":"name"}
    }))).unwrap();
    let pending = next_reply(&mut reader);
    tool(&pending, Some("index_not_ready"), true);
    writeln!(
        client,
        "{}",
        modern(
            json!(1932),
            "tools/call",
            json!({
                "name":"trellis_explore", "arguments":workspace_arguments()
            })
        )
    )
    .unwrap();
    let described = next_reply(&mut reader);
    tool(&described, Some("index_not_ready"), true);
    let pending = &described["result"]["structuredContent"];
    assert_eq!(pending["catchingUp"], true, "{described}");
    assert_eq!(pending["error"]["indexState"], "reconciling", "{described}");
    assert!(pending["error"]["currentBasis"].is_null());

    let version = runtime.state_version();
    resume_tx.send(()).unwrap();
    let ready_runtime = runtime.clone();
    tokio::task::spawn_blocking(move || {
        ready_runtime.wait_state_change(version, trellis::testing::HANG_BACKSTOP);
        assert_ne!(
            ready_runtime.state_version(),
            version,
            "startup did not publish a state transition"
        );
        assert!(
            ready_runtime.reconciliation_error().is_none(),
            "{:?}",
            ready_runtime.reconciliation_error()
        );
    })
    .await
    .unwrap();
    writeln!(
        client,
        "{}",
        modern(
            json!(1933),
            "tools/call",
            json!({
                "name":"trellis_explore", "arguments":workspace_arguments()
            })
        )
    )
    .unwrap();
    let ready = next_reply(&mut reader);
    tool(&ready, None, true);
    let ready = &ready["result"]["structuredContent"];
    assert_ne!(
        ready["basis"]["indexGeneration"],
        original.index_generation.to_string()
    );
    writeln!(client, "{}", modern(json!(1934), "tools/call", json!({
        "name":"trellis_search", "arguments":{"schemaVersion":1,"query":"UpgradeTarget","match":"name"}
    }))).unwrap();
    let found = next_reply(&mut reader);
    tool(&found, None, true);
    assert_eq!(
        spelled_hit(&found["result"]["structuredContent"]["data"]["hits"][0])["name"],
        "UpgradeTarget"
    );
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn explore_counts_persisted_selected_and_unselected_native_coverage() {
    use std::os::unix::net::UnixStream;
    use trellis::daemon::registry::CheckoutRegistry;
    use trellis::store::{
        Store,
        topology::{TopologyRoots, WorkspaceIdentity},
    };
    let temp = tempfile::tempdir().unwrap();
    let root = checkout(temp.path());
    for (path, text) in [
        ("a.java", "class A {}\n"),
        ("b.rs", "fn broken( {\n"),
        ("c.py", "def complete(): pass\n"),
        ("d.js", "function unselected() {}\n"),
    ] {
        fs::write(root.join(path), text).unwrap();
    }
    let identity = WorkspaceIdentity::discover(Some(&root), &root)
        .unwrap()
        .attach_marker()
        .unwrap();
    let store = trellis::testing::retry_admission(|| Store::open_for_tests(temp.path(), &root));
    let baseline = store.index_baseline().unwrap();
    assert_eq!(baseline.index_revision, 0);
    store.mcp_prepare_virgin_queue_for_tests().unwrap();
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (graph, native, capture) = trellis::indexer::index_workspace_bundle(
        &trellis::indexer::IndexOptions::new(root.clone()),
        store.root_id(),
        &cancel,
        |_| {},
    )
    .unwrap();
    let writer = store.publication_for_tests().unwrap();
    let pin = store
        .publish_native(&graph, &capture, &native, &writer, baseline, &cancel)
        .unwrap();
    store
        .mcp_set_coverage_for_tests(&writer, "c.py", true, "failed")
        .unwrap();
    store
        .mcp_set_coverage_for_tests(&writer, "d.js", false, "unsupported")
        .unwrap();
    drop(writer);
    drop(store);
    let topology =
        TopologyRoots::isolated_for_tests(temp.path().join("cache"), temp.path().join("data"));
    let mut registry = CheckoutRegistry::with_roots(topology);
    registry.attach_launch(48, &identity).unwrap();
    let (entered_tx, entered_rx) = mpsc::sync_channel(1);
    let (resume_tx, resume_rx) = mpsc::sync_channel(1);
    let resume_rx = std::sync::Mutex::new(resume_rx);
    // Installed before activation starts the worker, so startup cannot pass it first.
    registry.set_next_startup_hook_for_tests(std::sync::Arc::new(move || {
        entered_tx.send(()).unwrap();
        resume_rx
            .lock()
            .unwrap()
            .recv_timeout(trellis::testing::HANG_BACKSTOP)
            .unwrap();
    }));
    let runtime = registry.activate(&identity.root_key).unwrap();
    tokio::time::timeout(trellis::testing::HANG_BACKSTOP, async {
        loop {
            if entered_rx.try_recv().is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        let status = runtime.evidence_response().and_then(|(response, catching_up)| {
            let revision = response.status()?.revision;
            response.finish(revision).map(|revision| (revision, catching_up))
        });
        panic!(
            "H did not pause after persisted fixture: published={pin:?}, last_error={:?}, retry_waiting={}, catching_up={}, selected_status={status:?}",
            runtime.reconciliation_error(),
            runtime.retry_waiting_for_tests(),
            runtime.catching_up(),
        );
    });
    let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
    let (mut client, server) = UnixStream::pair().unwrap();
    client
        .set_read_timeout(Some(trellis::testing::HANG_BACKSTOP))
        .unwrap();
    let daemon_handle = tokio::runtime::Handle::current();
    let session = std::thread::spawn(move || {
        trellis::mcp::run_socket(
            trellis::mcp::OpenedWorkspace::new(identity)
                .with_call_workers_for_tests(Default::default()),
            server,
            registry,
            48,
            daemon_handle,
        )
    });
    writeln!(
        client,
        "{}",
        modern(
            json!(49),
            "tools/call",
            json!({"name":"trellis_explore","arguments":workspace_arguments()})
        )
    )
    .unwrap();
    let mut line = String::new();
    BufReader::new(client.try_clone().unwrap())
        .read_line(&mut line)
        .unwrap();
    let answer: Value = serde_json::from_str(&line).unwrap();
    tool(&answer, None, true);
    let envelope = &answer["result"]["structuredContent"];
    assert_eq!(
        explore_rows(&answer, "workspace_status")[0]["indexState"],
        "ready"
    );
    assert_eq!(envelope["catchingUp"], true);
    assert_eq!(
        envelope["basis"],
        json!({
        "indexGeneration":pin.index_generation.to_string(),"indexRevision":pin.index_revision})
    );
    let rows = explore_rows(&answer, "language");
    for (index, language, selected, complete, partial, failed, unselected) in [
        (0, "java", 1, 1, 0, 0, 0),
        (1, "rust", 1, 0, 1, 0, 0),
        (2, "python", 1, 0, 0, 1, 0),
        (3, "javascript", 0, 0, 0, 0, 1),
    ] {
        assert_eq!(rows[index]["language"], language);
        assert_eq!(
            rows[index]["coverage"],
            json!({"selected":selected,"complete":complete,
            "partial":partial,"failed":failed,"unselected":unselected})
        );
    }
    assert_eq!(envelope["partial"], true);
    resume_tx.send(()).unwrap();
    drop(client);
    session.join().unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_retries_direct_sqlite_contention_on_fresh_selected_snapshot() {
    use std::os::unix::net::UnixStream;
    use trellis::daemon::registry::CheckoutRegistry;
    use trellis::store::topology::{TopologyRoots, WorkspaceIdentity};
    let temp = tempfile::tempdir().unwrap();
    let root = checkout(temp.path());
    fs::write(root.join("busy.js"), "function stable() {}\n").unwrap();
    let identity = WorkspaceIdentity::discover(Some(&root), &root)
        .unwrap()
        .attach_marker()
        .unwrap();
    let topology =
        TopologyRoots::isolated_for_tests(temp.path().join("cache"), temp.path().join("data"));
    let mut registry = CheckoutRegistry::with_roots(topology);
    registry.attach_launch(50, &identity).unwrap();
    let runtime = registry.activate(&identity.root_key).unwrap();
    tokio::time::timeout(trellis::testing::HANG_BACKSTOP, async {
        loop {
            if let Ok((response, catching_up)) = runtime.evidence_response()
                && response.finish(()).is_ok()
                && !catching_up
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("initial startup reconciliation did not settle");
    let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
    let (mut client, server) = UnixStream::pair().unwrap();
    client
        .set_read_timeout(Some(trellis::testing::HANG_BACKSTOP))
        .unwrap();
    let daemon_handle = tokio::runtime::Handle::current();
    let session = std::thread::spawn(move || {
        trellis::mcp::run_socket(
            trellis::mcp::OpenedWorkspace::new(identity)
                .with_call_workers_for_tests(Default::default()),
            server,
            registry,
            50,
            daemon_handle,
        )
    });
    let describe = |client: &mut UnixStream, id: i64| {
        writeln!(
            client,
            "{}",
            modern(
                json!(id),
                "tools/call",
                json!({"name":"trellis_explore","arguments":workspace_arguments()})
            )
        )
        .unwrap();
        let mut line = String::new();
        BufReader::new(client.try_clone().unwrap())
            .read_line(&mut line)
            .unwrap();
        serde_json::from_str::<Value>(&line).unwrap()
    };
    runtime.mcp_busy_reads_for_tests(2).unwrap();
    let recovered = describe(&mut client, 51);
    tool(&recovered, None, true);
    assert_eq!(explore_languages(&recovered).len(), 5);
    assert!(
        recovered["result"]["structuredContent"]["basis"]["indexRevision"]
            .as_u64()
            .unwrap()
            > 0
    );
    // Selected reads stay busy for good, so only the call deadline can end
    // this call. Advance the checkout's MCP clock past it instead of waiting:
    // a server that waited for the reads instead would hang here.
    runtime.mcp_busy_reads_for_tests(usize::MAX).unwrap();
    runtime.advance_mcp_clock_for_tests(trellis::mcp::CALL_DEADLINE + Duration::from_secs(1));
    let expired = describe(&mut client, 52);
    tool(&expired, Some("deadline_exceeded"), true);
    let envelope = &expired["result"]["structuredContent"];
    assert!(envelope.get("data").is_none());
    assert_eq!(envelope["error"]["retryable"], true);
    let catalog = trellis::mcp::catalog::list(true, trellis::mcp::catalog::OutputSchemas::Full);
    let failure = catalog["tools"][0]["outputSchema"]["oneOf"]
        .as_array()
        .unwrap()
        .last()
        .unwrap();
    let codes = failure["properties"]["error"]["properties"]["code"]["enum"]
        .as_array()
        .unwrap()
        .clone();
    assert!(codes.contains(&envelope["error"]["code"]));
    runtime.mcp_busy_reads_for_tests(0).unwrap();
    drop(client);
    session.join().unwrap().unwrap();
}

#[test]
fn invalid_calls_and_unverified_paths_start_no_index() {
    let temp = tempfile::tempdir().unwrap();
    let root = checkout(temp.path());
    // A directory outside any repository is no checkout.
    let plain = temp.path().join("plain");
    fs::create_dir(&plain).unwrap();
    for legacy in [false, true] {
        let mut peer = Peer::start(Some(&root));
        if legacy {
            ready_legacy(&mut peer);
        } else {
            assert_eq!(
                peer.ask(modern(json!(1), "server/discover", json!({})))["result"]["resultType"],
                "complete"
            );
        }
        no_db_under(peer._home.path());
        for (index, (name, _)) in default_calls().into_iter().enumerate() {
            let invalid = peer.ask(call(
                legacy,
                json!(10 + index),
                name,
                json!({"schemaVersion":1,"unexpected":"reject"}),
            ));
            tool(&invalid, Some("invalid_request"), !legacy);
            no_db_under(peer._home.path());
        }
        for (offset, (name, mut arguments)) in default_calls().into_iter().enumerate() {
            arguments["workspace"] = json!(plain);
            let reply = peer.ask(call(legacy, json!(20 + offset), name, arguments));
            tool(&reply, Some("workspace_selection_failed"), !legacy);
            no_db_under(peer._home.path());
        }
        peer.assert_success("trellis mcp");
    }
}

/// #2083: in a checkout that was never indexed, repeating any one call succeeds without
/// another call, for the session's own checkout and for one selected with `workspace`.
#[test]
fn repeating_one_call_in_a_never_indexed_checkout_succeeds() {
    for selected in [false, true] {
        for (name, arguments) in [
            (
                "trellis_explore",
                json!({"schemaVersion":1,"target":"a.js","kind":"file"}),
            ),
            (
                "trellis_search",
                json!({"schemaVersion":1,"query":"Alpha","match":"name"}),
            ),
            (
                "trellis_show",
                json!({"schemaVersion":1,"target":"a.js","kind":"file","line":1}),
            ),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let root = checkout(temp.path());
            fs::write(root.join("a.js"), "function Alpha() {}\n").unwrap();
            let other = tempfile::tempdir().unwrap();
            let mut arguments = arguments;
            let launch = if selected {
                arguments["workspace"] = json!(root);
                checkout(other.path())
            } else {
                root.clone()
            };
            for repository in [&root, &launch] {
                git_selection(repository, &["init", "--quiet"]); // `workspace` asks Git
            }
            let mut peer = Peer::start(Some(&launch));
            let mut reply = Value::Null;
            trellis::testing::wait_until("the repeated call succeeds", || {
                reply = peer.ask(call(false, json!(1), name, arguments.clone()));
                let error = &reply["result"]["structuredContent"]["error"];
                match error["code"].as_str() {
                    None => return true,
                    // Until then every answer says that the index is being made.
                    Some("index_not_ready") => {
                        assert_eq!(error["retryable"], true, "{reply}");
                        assert_eq!(error["indexState"], "indexing", "{reply}");
                        assert!(error.get("progress").is_some(), "{reply}");
                    }
                    Some("rebuild_in_progress" | "building") => {}
                    Some(_) => panic!("{name}: {reply}"),
                }
                false
            });
            tool(&reply, None, true);
            let data = &reply["result"]["structuredContent"]["data"];
            match name {
                "trellis_search" => {
                    assert_eq!(spelled_hit(&data["hits"][0])["name"], "Alpha", "{reply}")
                }
                "trellis_show" => assert_eq!(data["outcome"], "no_viewer", "{reply}"),
                _ => assert_eq!(data["resolved"]["kind"], "file", "{reply}"),
            }
            peer.assert_success("trellis mcp");
        }
    }
}

/// #2083: once the first index keeps failing (#401), no call or prompt says "retry" any
/// more: each names the cause, as `trellis status` does.
#[test]
fn a_first_index_that_keeps_failing_ends_the_retries() {
    let temp = tempfile::tempdir().unwrap();
    let root = checkout(temp.path());
    let mut peer = Peer::start_with_phase_env(
        Some(&root),
        None,
        &[(
            "TRELLIS_TEST_DAEMON_STARTUP_FAIL",
            std::ffi::OsStr::new("1"),
        )],
    );
    let mut calls: Vec<Value> = default_calls()
        .into_iter()
        .map(|(name, arguments)| call(false, json!(1), name, arguments))
        .collect();
    calls.push(modern(
        json!(1),
        "prompts/get",
        json!({"name":"trellis_propose_rules","arguments":{}}),
    ));
    for frame in calls {
        let mut error = Value::Null;
        trellis::testing::wait_until("the blocked startup is reported", || {
            let reply = peer.ask(frame.clone());
            error = match reply.get("error") {
                Some(protocol) => protocol["data"].clone(),
                None => reply["result"]["structuredContent"]["error"].clone(),
            };
            error["code"] != "index_not_ready"
        });
        assert_eq!(error["code"], "store_unavailable", "{error}");
        assert_eq!(error["retryable"], false, "{error}");
        assert_eq!(
            error["message"], "The index can't be built: recovery_blocked: internal error",
            "{error}"
        );
    }
    peer.assert_success("trellis mcp");
}

/// A read gate that holds every MCP selected read until opened.
#[derive(Clone, Default)]
pub(crate) struct ReadGate(std::sync::Arc<(std::sync::Mutex<(usize, bool)>, std::sync::Condvar)>);
impl ReadGate {
    pub(crate) fn hook(&self) -> std::sync::Arc<dyn Fn() + Send + Sync> {
        let gate = self.clone();
        std::sync::Arc::new(move || {
            let (state, changed) = &*gate.0;
            let mut held = state.lock().unwrap();
            held.0 += 1;
            changed.notify_all();
            while !held.1 {
                held = changed.wait(held).unwrap();
            }
        })
    }
    /// Wait (bounded only by the hang backstop) until `count` reads are held.
    pub(crate) fn await_held(&self, count: usize) {
        let (state, changed) = &*self.0;
        let held = state.lock().unwrap();
        let (held, timeout) = changed
            .wait_timeout_while(held, trellis::testing::HANG_BACKSTOP, |held| held.0 < count)
            .unwrap();
        assert!(!timeout.timed_out(), "only {} reads were held", held.0);
    }
    pub(crate) fn open(&self) {
        let (state, changed) = &*self.0;
        // Poison-tolerant: `Drop` opens the gate while a failed test unwinds,
        // and a second panic there would abort the whole test binary.
        state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .1 = true;
        changed.notify_all();
    }
}
impl Drop for ReadGate {
    fn drop(&mut self) {
        // Never strand held readers when a test fails.
        if std::sync::Arc::strong_count(&self.0) == 1 {
            self.open();
        }
    }
}

/// An activated, settled checkout and its daemon registry.
async fn ready_registry(
    temp: &Path,
    session: u64,
) -> (
    trellis::store::topology::WorkspaceIdentity,
    std::sync::Arc<tokio::sync::Mutex<trellis::daemon::registry::CheckoutRegistry>>,
    std::sync::Arc<trellis::daemon::registry::CheckoutRuntime>,
) {
    use trellis::daemon::registry::CheckoutRegistry;
    use trellis::store::topology::{TopologyRoots, WorkspaceIdentity};
    let root = checkout(temp);
    fs::write(root.join("a.js"), "function held() {}\n").unwrap();
    let identity = WorkspaceIdentity::discover(Some(&root), &root)
        .unwrap()
        .attach_marker()
        .unwrap();
    let topology = TopologyRoots::isolated_for_tests(temp.join("cache"), temp.join("data"));
    let mut registry = CheckoutRegistry::with_roots(topology);
    registry.attach_launch(session, &identity).unwrap();
    let runtime = registry.activate(&identity.root_key).unwrap();
    tokio::time::timeout(trellis::testing::HANG_BACKSTOP, async {
        loop {
            if let Ok((response, catching_up)) = runtime.evidence_response()
                && response.finish(()).is_ok()
                && !catching_up
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("startup reconciliation did not finish");
    let identity = WorkspaceIdentity::discover(Some(&root), &root)
        .unwrap()
        .attach_marker()
        .unwrap();
    (
        identity,
        std::sync::Arc::new(tokio::sync::Mutex::new(registry)),
        runtime,
    )
}

/// Wait for the checkout's Architecture build, on the owner's signal: an unscoped read that
/// beats it to the 5 s call deadline answers a retryable failure, on purpose.
pub(crate) async fn architecture_built(
    registry: &std::sync::Arc<tokio::sync::Mutex<trellis::daemon::registry::CheckoutRegistry>>,
    identity: &trellis::store::topology::WorkspaceIdentity,
) {
    let runtime = registry.lock().await.activate(&identity.root_key).unwrap();
    tokio::task::spawn_blocking(move || runtime.await_architecture_for_tests())
        .await
        .unwrap();
}

/// Have the owner build the published head's core while startup is held: an Explore read waits
/// for a build and starts none.
pub(crate) async fn architecture_built_while_held(
    registry: &std::sync::Arc<tokio::sync::Mutex<trellis::daemon::registry::CheckoutRegistry>>,
    identity: &trellis::store::topology::WorkspaceIdentity,
) {
    let runtime = registry.lock().await.runtime(&identity.root_key).unwrap();
    let scheduler = runtime.browser_scheduler().unwrap();
    scheduler.architecture_hint();
    tokio::task::spawn_blocking(move || scheduler.await_architecture_idle_for_tests())
        .await
        .unwrap();
}

/// One daemon-socket MCP connection served on a thread, with every handler enabled.
pub(crate) fn socket_session(
    identity: &trellis::store::topology::WorkspaceIdentity,
    registry: &std::sync::Arc<tokio::sync::Mutex<trellis::daemon::registry::CheckoutRegistry>>,
    session: u64,
    deadline: Option<Duration>,
) -> (
    std::os::unix::net::UnixStream,
    BufReader<std::os::unix::net::UnixStream>,
    std::thread::JoinHandle<std::io::Result<()>>,
) {
    hooked_session(identity, registry, session, deadline, Default::default())
}

/// A [`socket_session`] whose call workers count against `workers`, its
/// test's own budget, never the process-wide one the other tests in this
/// binary share (#869).
fn budgeted_session(
    identity: &trellis::store::topology::WorkspaceIdentity,
    registry: &std::sync::Arc<tokio::sync::Mutex<trellis::daemon::registry::CheckoutRegistry>>,
    session: u64,
    deadline: Option<Duration>,
    workers: &trellis::mcp::CallWorkersForTests,
) -> (
    std::os::unix::net::UnixStream,
    BufReader<std::os::unix::net::UnixStream>,
    std::thread::JoinHandle<std::io::Result<()>>,
) {
    served_session(
        identity,
        registry,
        session,
        deadline,
        Default::default(),
        workers.clone(),
    )
}

/// A session with its own call-worker budget, never the process-wide one the
/// other tests in this binary share (#869).
pub(crate) fn hooked_session(
    identity: &trellis::store::topology::WorkspaceIdentity,
    registry: &std::sync::Arc<tokio::sync::Mutex<trellis::daemon::registry::CheckoutRegistry>>,
    session: u64,
    deadline: Option<Duration>,
    hooks: trellis::mcp::TransportHooksForTests,
) -> (
    std::os::unix::net::UnixStream,
    BufReader<std::os::unix::net::UnixStream>,
    std::thread::JoinHandle<std::io::Result<()>>,
) {
    served_session(
        identity,
        registry,
        session,
        deadline,
        hooks,
        Default::default(),
    )
}

/// Pauses `runtime`'s MCP call clock and gives the connection hooks that read it, so a
/// call's deadline and budgets pass only when the test advances the clock, however loaded
/// the host is (#197). The origin is past, so an accidental real-clock check fails. The
/// connection then has no expiry timer: after advancing, send a frame to wake it.
pub(crate) fn paused_clock_hooks(
    runtime: &std::sync::Arc<trellis::daemon::registry::CheckoutRuntime>,
) -> trellis::mcp::TransportHooksForTests {
    runtime
        .freeze_mcp_call_clock_for_tests(std::time::Instant::now() - trellis::mcp::CALL_DEADLINE);
    let clock = runtime.clone();
    trellis::mcp::TransportHooksForTests {
        paused_clock_for_tests: Some(std::sync::Arc::new(move || {
            clock.mcp_call_clock_now_for_tests()
        })),
        ..Default::default()
    }
}

/// Moves a paused call clock past the deadline of held call 1 and returns its reply. `wake`,
/// with ID 2, gives the coordinator the input on which it notices the expiry.
fn expire_held_call(
    runtime: &trellis::daemon::registry::CheckoutRuntime,
    client: &mut std::os::unix::net::UnixStream,
    reader: &mut BufReader<std::os::unix::net::UnixStream>,
    wake: &Value,
) -> Value {
    runtime.advance_mcp_clock_for_tests(trellis::mcp::CALL_DEADLINE);
    writeln!(client, "{wake}").unwrap();
    let mut replies = [next_reply(reader), next_reply(reader)];
    replies.sort_by_key(|reply| reply["id"].as_i64());
    let [expired, woken] = replies;
    assert_eq!(expired["id"], 1, "{expired}");
    assert_eq!(woken["id"], 2, "{woken}");
    assert!(woken["result"].is_object(), "{woken}");
    expired
}

fn served_session(
    identity: &trellis::store::topology::WorkspaceIdentity,
    registry: &std::sync::Arc<tokio::sync::Mutex<trellis::daemon::registry::CheckoutRegistry>>,
    session: u64,
    deadline: Option<Duration>,
    hooks: trellis::mcp::TransportHooksForTests,
    workers: trellis::mcp::CallWorkersForTests,
) -> (
    std::os::unix::net::UnixStream,
    BufReader<std::os::unix::net::UnixStream>,
    std::thread::JoinHandle<std::io::Result<()>>,
) {
    let (client, server) = std::os::unix::net::UnixStream::pair().unwrap();
    client
        .set_read_timeout(Some(trellis::testing::HANG_BACKSTOP))
        .unwrap();
    let mut workspace = trellis::mcp::OpenedWorkspace::new(
        trellis::store::topology::WorkspaceIdentity::discover(Some(&identity.root), &identity.root)
            .unwrap()
            .attach_marker()
            .unwrap(),
    );
    if let Some(deadline) = deadline {
        workspace = workspace.with_call_deadline_for_tests(deadline);
    }
    let workspace = workspace
        .with_transport_hooks_for_tests(hooks)
        .with_call_workers_for_tests(workers);
    let registry = registry.clone();
    let handle = tokio::runtime::Handle::current();
    let thread = std::thread::spawn(move || {
        trellis::mcp::run_socket(workspace, server, registry, session, handle)
    });
    let reader = BufReader::new(client.try_clone().unwrap());
    (client, reader, thread)
}

/// A small read of the checkout: its status, languages and apps.
pub(crate) fn workspace_arguments() -> Value {
    json!({"schemaVersion":1,"target":".","kind":"workspace","aspects":["declaration"]})
}

fn workspace_call(id: i64) -> Value {
    modern(
        json!(id),
        "tools/call",
        json!({"name":"trellis_explore","arguments":workspace_arguments()}),
    )
}

pub(crate) fn next_reply(reader: &mut BufReader<std::os::unix::net::UnixStream>) -> Value {
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap()
}

/// Observe dispatch order at the coordinator, independently of worker scheduling.
#[derive(Debug, PartialEq, Eq)]
enum AdmissionEvent {
    Started(i64),
    Queued(i64),
}

fn admission_hooks(
    runtime: &std::sync::Arc<trellis::daemon::registry::CheckoutRuntime>,
) -> (
    trellis::mcp::TransportHooksForTests,
    std::sync::mpsc::Receiver<AdmissionEvent>,
) {
    let clock = runtime.clone();
    let (send, events) = std::sync::mpsc::channel();
    let queued = send.clone();
    (
        trellis::mcp::TransportHooksForTests {
            paused_clock_for_tests: Some(std::sync::Arc::new(move || {
                clock.mcp_call_clock_now_for_tests()
            })),
            call_admitted: Some(std::sync::Arc::new(move |id| {
                let _ = send.send(AdmissionEvent::Started(id.as_i64().unwrap()));
            })),
            call_queued: Some(std::sync::Arc::new(move |id| {
                let _ = queued.send(AdmissionEvent::Queued(id.as_i64().unwrap()));
            })),
            ..Default::default()
        },
        events,
    )
}

fn admission_event(events: &std::sync::mpsc::Receiver<AdmissionEvent>) -> AdmissionEvent {
    events
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .unwrap()
}

fn admission_failure(reply: &Value, message: &str) {
    let envelope = &reply["result"]["structuredContent"];
    assert_eq!(envelope["error"]["code"], "too_many_requests", "{reply}");
    assert_eq!(envelope["error"]["retryable"], true, "{reply}");
    assert_eq!(envelope["error"]["message"], message, "{reply}");
    assert_eq!(
        reply["result"]["content"][0]["text"],
        format!("trellis_explore failed: too_many_requests: {message}")
    );
    assert_eq!(envelope["error"]["attemptedWorkspace"]["kind"], "path");
    assert!(envelope.get("workspace").is_none() && envelope.get("catchingUp").is_none());
}

const ACTIVE_CALLS: i64 = 8;
const FIRST_WAITING_CALL: i64 = ACTIVE_CALLS + 1;
const CALLS_AT_CAPACITY: i64 = ACTIVE_CALLS + 32;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn admission_starts_sixteen_calls_in_fifo_order_eight_at_a_time() {
    let temp = tempfile::tempdir().unwrap();
    let (identity, registry, runtime) = ready_registry(temp.path(), 71).await;
    runtime.freeze_mcp_call_clock_for_tests(std::time::Instant::now());
    let gate = ReadGate::default();
    runtime.set_mcp_read_gate_for_tests(gate.hook());
    let (hooks, events) = admission_hooks(&runtime);
    let workers = trellis::mcp::CallWorkersForTests::default();
    let (mut client, mut reader, session) =
        served_session(&identity, &registry, 71, None, hooks, workers.clone());
    for id in 1..=2 * ACTIVE_CALLS {
        writeln!(client, "{}", workspace_call(id)).unwrap();
    }
    for id in 1..=ACTIVE_CALLS {
        assert_eq!(admission_event(&events), AdmissionEvent::Started(id));
    }
    for id in FIRST_WAITING_CALL..=2 * ACTIVE_CALLS {
        assert_eq!(admission_event(&events), AdmissionEvent::Queued(id));
    }
    gate.await_held(ACTIVE_CALLS as usize);
    assert_eq!(workers.live(), ACTIVE_CALLS as usize);
    gate.open();
    // Drain replies before waiting for the second wave's admission events:
    // a call holds its active slot through the blocking socket write, and
    // the first wave's replies need not fit in the socket buffer together.
    let mut answered: Vec<i64> = (0..2 * ACTIVE_CALLS)
        .map(|_| {
            let reply = next_reply(&mut reader);
            tool(&reply, None, true);
            reply["id"].as_i64().unwrap()
        })
        .collect();
    for id in FIRST_WAITING_CALL..=2 * ACTIVE_CALLS {
        assert_eq!(admission_event(&events), AdmissionEvent::Started(id));
    }
    answered.sort_unstable();
    assert_eq!(answered, (1..=2 * ACTIVE_CALLS).collect::<Vec<_>>());
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
    workers.await_idle();
}

/// Decision 0009 §7: a call worker keeps its permit until its thread exits,
/// even after its call answered deadline_exceeded. Releasing a worker wakes a
/// waiting connection without another frame arriving there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn admission_waits_for_daemon_workers_even_after_their_calls_expire() {
    let temp = tempfile::tempdir().unwrap();
    let (identity, registry, runtime) = ready_registry(temp.path(), 72).await;
    runtime.freeze_mcp_call_clock_for_tests(std::time::Instant::now());
    let gate = ReadGate::default();
    runtime.set_mcp_read_gate_for_tests(gate.hook());
    let workers = trellis::mcp::CallWorkersForTests::default();
    let mut connections = Vec::new();
    for connection in 0..2 {
        let (hooks, events) = admission_hooks(&runtime);
        let (mut client, reader, session) =
            served_session(&identity, &registry, 72, None, hooks, workers.clone());
        for call in 0..ACTIVE_CALLS {
            writeln!(client, "{}", workspace_call(connection * 10 + call)).unwrap();
            assert_eq!(
                admission_event(&events),
                AdmissionEvent::Started(connection * 10 + call)
            );
        }
        connections.push((client, reader, session));
    }
    gate.await_held(16);
    assert_eq!(workers.live(), 16);
    runtime.advance_mcp_clock_for_tests(trellis::mcp::CALL_DEADLINE);
    for (client, reader, _) in &mut connections {
        writeln!(client, "{}", modern(json!(80), "tools/list", json!({}))).unwrap();
        for _ in 0..ACTIVE_CALLS {
            let reply = next_reply(reader);
            assert_eq!(
                reply["result"]["structuredContent"]["error"]["code"], "deadline_exceeded",
                "{reply}"
            );
        }
        assert_eq!(next_reply(reader)["id"], 80);
    }
    // A new connection: every permit is still held by a timed-out worker.
    let (hooks, events) = admission_hooks(&runtime);
    let (mut client, mut reader, session) =
        served_session(&identity, &registry, 72, None, hooks, workers.clone());
    writeln!(client, "{}", workspace_call(99)).unwrap();
    assert_eq!(admission_event(&events), AdmissionEvent::Queued(99));
    assert_eq!(workers.live(), 16);
    runtime.advance_mcp_clock_for_tests(Duration::from_secs(10));
    writeln!(client, "{}", workspace_call(100)).unwrap();
    let expired = next_reply(&mut reader);
    assert_eq!(expired["id"], 99);
    admission_failure(
        &expired,
        "Tool call exceeded the admission queue wait (limit 10 seconds)",
    );
    assert_eq!(admission_event(&events), AdmissionEvent::Queued(100));
    assert_eq!(workers.live(), 16);
    gate.open(); // The idle third connection receives no further input.
    assert_eq!(admission_event(&events), AdmissionEvent::Started(100));
    tool(&next_reply(&mut reader), None, true);
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
    for (client, reader, session) in connections {
        drop(reader);
        drop(client);
        session.join().unwrap().unwrap();
    }
    workers.await_idle();
}

/// #1584 with #1704: explore calls share the FIFO admission. A thirty-third waiting call is
/// refused with the typed pre-resolution `too_many_requests`, which validates against
/// explore's advertised full schema and envelope.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_calls_share_fifo_admission_and_its_typed_refusal() {
    use trellis::mcp::catalog::{OutputSchemas, advertised};
    let temp = tempfile::tempdir().unwrap();
    let (identity, registry, runtime) = ready_registry(temp.path(), 71).await;
    runtime.freeze_mcp_call_clock_for_tests(std::time::Instant::now());
    let gate = ReadGate::default();
    runtime.set_mcp_read_gate_for_tests(gate.hook());
    let (hooks, events) = admission_hooks(&runtime);
    let workers = trellis::mcp::CallWorkersForTests::default();
    let (mut client, mut reader, session) =
        served_session(&identity, &registry, 71, None, hooks, workers.clone());
    let explore = |id: i64| {
        modern(
            json!(id),
            "tools/call",
            json!({"name":"trellis_explore","arguments":
                {"schemaVersion":1,"target":"held","kind":"symbol","aspects":["declaration"]}}),
        )
    };
    for id in 1..=CALLS_AT_CAPACITY {
        writeln!(client, "{}", explore(id)).unwrap();
        let expected = if id <= ACTIVE_CALLS {
            AdmissionEvent::Started(id)
        } else {
            AdmissionEvent::Queued(id)
        };
        assert_eq!(admission_event(&events), expected);
    }
    let overflow = CALLS_AT_CAPACITY + 1;
    writeln!(client, "{}", explore(overflow)).unwrap();
    let refused = next_reply(&mut reader);
    assert_eq!(refused["id"], overflow);
    let envelope = &refused["result"]["structuredContent"];
    assert_eq!(envelope["error"]["code"], "too_many_requests", "{refused}");
    assert_eq!(envelope["error"]["retryable"], true);
    assert_eq!(
        envelope["error"]["message"],
        "Too many queued tool calls on this connection (limit 32)"
    );
    assert_eq!(
        refused["result"]["content"][0]["text"],
        "trellis_explore failed: too_many_requests: \
         Too many queued tool calls on this connection (limit 32)"
    );
    assert!(envelope["error"]["currentBasis"].is_null());
    assert!(envelope.get("workspace").is_none() && envelope.get("catchingUp").is_none());
    validate_structured_content(&[json!({"name":"trellis_explore",
        "structuredContent":envelope,
        "fullSchema":advertised(OutputSchemas::Full)[0]["outputSchema"],
        "advertisedSchema":advertised(OutputSchemas::Envelope)[0]["outputSchema"]})]);
    gate.open();
    for _ in 0..CALLS_AT_CAPACITY {
        let reply = next_reply(&mut reader);
        assert_eq!(reply["result"]["isError"], false, "{reply}");
    }
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
    workers.await_idle();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn admission_refuses_only_at_capacity_and_drains_in_fifo_order() {
    let temp = tempfile::tempdir().unwrap();
    let (identity, registry, runtime) = ready_registry(temp.path(), 71).await;
    runtime.freeze_mcp_call_clock_for_tests(std::time::Instant::now());
    let gate = ReadGate::default();
    runtime.set_mcp_read_gate_for_tests(gate.hook());
    let (hooks, events) = admission_hooks(&runtime);
    let workers = trellis::mcp::CallWorkersForTests::default();
    let (mut client, mut reader, session) =
        served_session(&identity, &registry, 71, None, hooks, workers.clone());
    for id in 1..=CALLS_AT_CAPACITY {
        writeln!(client, "{}", workspace_call(id)).unwrap();
        let expected = if id <= ACTIVE_CALLS {
            AdmissionEvent::Started(id)
        } else {
            AdmissionEvent::Queued(id)
        };
        assert_eq!(admission_event(&events), expected);
    }
    let overflow = CALLS_AT_CAPACITY + 1;
    let replacement = overflow + 1;
    let invalid = modern(
        json!("invalid"),
        "tools/call",
        json!({"name":"trellis_explore","arguments":{}}),
    );
    writeln!(client, "{invalid}").unwrap();
    writeln!(client, "{}", workspace_call(overflow)).unwrap();
    writeln!(client, "{}", modern(json!("list"), "tools/list", json!({}))).unwrap();
    let invalid = next_reply(&mut reader);
    assert_eq!(invalid["id"], "invalid");
    assert_eq!(
        invalid["result"]["structuredContent"]["error"]["code"],
        "invalid_request"
    );
    let refused = next_reply(&mut reader);
    assert_eq!(refused["id"], overflow);
    admission_failure(
        &refused,
        "Too many queued tool calls on this connection (limit 32)",
    );
    assert_eq!(next_reply(&mut reader)["id"], "list");
    assert!(events.try_recv().is_err());
    // A cancelled queue entry makes room without waiting for any active call.
    let cancelled = ACTIVE_CALLS + 13;
    writeln!(client, "{}", cancel_frame(cancelled)).unwrap();
    writeln!(client, "{}", workspace_call(replacement)).unwrap();
    assert_eq!(
        admission_event(&events),
        AdmissionEvent::Queued(replacement)
    );
    gate.open();
    let mut answered = Vec::new();
    for _ in 0..CALLS_AT_CAPACITY {
        let reply = next_reply(&mut reader);
        tool(&reply, None, true);
        answered.push(reply["id"].as_i64().unwrap());
    }
    let kept = |id: &i64| *id != cancelled && *id != overflow;
    for id in (FIRST_WAITING_CALL..=replacement).filter(kept) {
        assert_eq!(admission_event(&events), AdmissionEvent::Started(id));
    }
    answered.sort_unstable();
    assert_eq!(answered, (1..=replacement).filter(kept).collect::<Vec<_>>());
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
    assert!(events.try_recv().is_err(), "a dropped call started");
    workers.await_idle();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn admission_wait_expires_at_ten_seconds_without_starting_work() {
    let temp = tempfile::tempdir().unwrap();
    let (identity, registry, runtime) = ready_registry(temp.path(), 71).await;
    runtime.freeze_mcp_call_clock_for_tests(std::time::Instant::now());
    let gate = ReadGate::default();
    runtime.set_mcp_read_gate_for_tests(gate.hook());
    let (hooks, events) = admission_hooks(&runtime);
    let workers = trellis::mcp::CallWorkersForTests::default();
    let (mut client, mut reader, session) =
        served_session(&identity, &registry, 71, None, hooks, workers.clone());
    for id in 1..=CALLS_AT_CAPACITY {
        writeln!(client, "{}", workspace_call(id)).unwrap();
    }
    for id in 1..=ACTIVE_CALLS {
        assert_eq!(admission_event(&events), AdmissionEvent::Started(id));
    }
    for id in FIRST_WAITING_CALL..=CALLS_AT_CAPACITY {
        assert_eq!(admission_event(&events), AdmissionEvent::Queued(id));
    }
    gate.await_held(ACTIVE_CALLS as usize);
    runtime.advance_mcp_clock_for_tests(Duration::from_secs(10));
    // Wake the controlled-clock coordinator. It frees active slots at the
    // same turn as the queue expiry; a free slot must not win over expiry.
    writeln!(client, "{}", modern(json!("list"), "tools/list", json!({}))).unwrap();
    for id in 1..=ACTIVE_CALLS {
        let reply = next_reply(&mut reader);
        assert_eq!(reply["id"], id);
        assert_eq!(
            reply["result"]["structuredContent"]["error"]["code"],
            "deadline_exceeded"
        );
    }
    for id in FIRST_WAITING_CALL..=CALLS_AT_CAPACITY {
        let expired = next_reply(&mut reader);
        assert_eq!(expired["id"], id);
        admission_failure(
            &expired,
            "Tool call exceeded the admission queue wait (limit 10 seconds)",
        );
    }
    assert_eq!(next_reply(&mut reader)["id"], "list");
    writeln!(client, "{}", workspace_call(CALLS_AT_CAPACITY + 1)).unwrap();
    assert_eq!(
        admission_event(&events),
        AdmissionEvent::Started(CALLS_AT_CAPACITY + 1)
    );
    gate.open();
    let reply = next_reply(&mut reader);
    assert_eq!(reply["id"], CALLS_AT_CAPACITY + 1);
    tool(&reply, None, true);
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
    workers.await_idle();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn admission_after_three_seconds_leaves_the_full_work_deadline() {
    for work_ms in [4_999, 5_000] {
        let temp = tempfile::tempdir().unwrap();
        let (identity, registry, runtime) = ready_registry(temp.path(), 71).await;
        runtime.freeze_mcp_call_clock_for_tests(std::time::Instant::now());
        let gate = ReadGate::default();
        runtime.set_mcp_read_gate_for_tests(gate.hook());
        let (hooks, events) = admission_hooks(&runtime);
        let workers = trellis::mcp::CallWorkersForTests::default();
        let (mut client, mut reader, session) =
            served_session(&identity, &registry, 71, None, hooks, workers.clone());
        for id in 1..=FIRST_WAITING_CALL {
            writeln!(client, "{}", workspace_call(id)).unwrap();
        }
        for id in 1..=ACTIVE_CALLS {
            assert_eq!(admission_event(&events), AdmissionEvent::Started(id));
        }
        assert_eq!(
            admission_event(&events),
            AdmissionEvent::Queued(FIRST_WAITING_CALL)
        );
        gate.await_held(ACTIVE_CALLS as usize);
        runtime.advance_mcp_clock_for_tests(Duration::from_secs(3));
        writeln!(client, "{}", cancel_frame(1)).unwrap();
        assert_eq!(
            admission_event(&events),
            AdmissionEvent::Started(FIRST_WAITING_CALL)
        );
        gate.await_held(FIRST_WAITING_CALL as usize);
        runtime.advance_mcp_clock_for_tests(Duration::from_millis(work_ms));
        gate.open();
        let reply = (0..ACTIVE_CALLS)
            .map(|_| next_reply(&mut reader))
            .find(|reply| reply["id"] == FIRST_WAITING_CALL)
            .expect("queued call was not answered");
        if work_ms == 4_999 {
            tool(&reply, None, true);
        } else {
            assert_eq!(
                reply["result"]["structuredContent"]["error"]["code"],
                "deadline_exceeded"
            );
        }
        drop(reader);
        drop(client);
        session.join().unwrap().unwrap();
        workers.await_idle();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn admission_cancellation_after_grant_releases_both_permits_before_dispatch() {
    let temp = tempfile::tempdir().unwrap();
    let (identity, registry, runtime) = ready_registry(temp.path(), 71).await;
    runtime.freeze_mcp_call_clock_for_tests(std::time::Instant::now());
    let gate = ReadGate::default();
    runtime.set_mcp_read_gate_for_tests(gate.hook());
    let (mut hooks, events) = admission_hooks(&runtime);
    let (frame_read, read) = frames_read();
    hooks.frame_read = Some(frame_read);
    let (entered, granted) = std::sync::mpsc::channel();
    let (resume, release) = std::sync::mpsc::channel();
    let release = std::sync::Mutex::new(release);
    hooks.before_queued_start = Some(std::sync::Arc::new(move |id| {
        if id == &json!(FIRST_WAITING_CALL) {
            let _ = entered.send(());
            let _ = release.lock().unwrap().recv();
        }
    }));
    let workers = trellis::mcp::CallWorkersForTests::default();
    let (mut client, mut reader, session) =
        served_session(&identity, &registry, 71, None, hooks, workers.clone());
    let backstop = trellis::testing::HANG_BACKSTOP;
    for id in 1..=FIRST_WAITING_CALL + 1 {
        writeln!(client, "{}", workspace_call(id)).unwrap();
        read.recv_timeout(backstop).unwrap();
    }
    for id in 1..=ACTIVE_CALLS {
        assert_eq!(admission_event(&events), AdmissionEvent::Started(id));
    }
    for id in FIRST_WAITING_CALL..=FIRST_WAITING_CALL + 1 {
        assert_eq!(admission_event(&events), AdmissionEvent::Queued(id));
    }
    gate.await_held(ACTIVE_CALLS as usize);
    writeln!(client, "{}", cancel_frame(1)).unwrap();
    read.recv_timeout(backstop).unwrap();
    granted.recv_timeout(backstop).unwrap();
    writeln!(client, "{}", cancel_frame(FIRST_WAITING_CALL)).unwrap();
    read.recv_timeout(backstop).unwrap();
    resume.send(()).unwrap();
    assert_eq!(
        admission_event(&events),
        AdmissionEvent::Started(FIRST_WAITING_CALL + 1)
    );
    gate.await_held(FIRST_WAITING_CALL as usize);
    assert_eq!(
        workers.live(),
        FIRST_WAITING_CALL as usize,
        "the cancelled worker permit leaked"
    );
    gate.open();

    let mut answered = Vec::new();
    for _ in 0..ACTIVE_CALLS {
        let reply = next_reply(&mut reader);
        tool(&reply, None, true);
        answered.push(reply["id"].as_i64().unwrap());
    }
    answered.sort_unstable();
    assert_eq!(
        answered,
        (2..=ACTIVE_CALLS)
            .chain([FIRST_WAITING_CALL + 1])
            .collect::<Vec<_>>()
    );
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
    workers.await_idle();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn admission_disconnect_removes_waiters_and_releases_every_slot() {
    let temp = tempfile::tempdir().unwrap();
    let (identity, registry, runtime) = ready_registry(temp.path(), 71).await;
    runtime.freeze_mcp_call_clock_for_tests(std::time::Instant::now());
    let gate = ReadGate::default();
    runtime.set_mcp_read_gate_for_tests(gate.hook());
    let (hooks, events) = admission_hooks(&runtime);
    let workers = trellis::mcp::CallWorkersForTests::default();
    let (mut client, reader, session) =
        served_session(&identity, &registry, 71, None, hooks, workers.clone());
    for id in 1..=CALLS_AT_CAPACITY {
        writeln!(client, "{}", workspace_call(id)).unwrap();
    }
    for id in 1..=ACTIVE_CALLS {
        assert_eq!(admission_event(&events), AdmissionEvent::Started(id));
    }
    for id in FIRST_WAITING_CALL..=CALLS_AT_CAPACITY {
        assert_eq!(admission_event(&events), AdmissionEvent::Queued(id));
    }
    gate.await_held(ACTIVE_CALLS as usize);
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
    assert!(
        events.try_recv().is_err(),
        "queued work started on disconnect"
    );
    gate.open();
    workers.await_idle();

    registry.lock().await.attach_launch(73, &identity).unwrap();
    let (mut client, mut reader, session) =
        budgeted_session(&identity, &registry, 73, None, &workers);
    writeln!(client, "{}", workspace_call(CALLS_AT_CAPACITY + 1)).unwrap();
    tool(&next_reply(&mut reader), None, true);
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
    workers.await_idle();
}

/// Decision 0009 §7: a cancelled call writes nothing and its worker exits.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_call_writes_nothing_and_its_worker_exits() {
    let temp = tempfile::tempdir().unwrap();
    let (identity, registry, runtime) = ready_registry(temp.path(), 73).await;
    let gate = ReadGate::default();
    runtime.set_mcp_read_gate_for_tests(gate.hook());
    let workers = trellis::mcp::CallWorkersForTests::default();
    let (mut client, mut reader, session) =
        budgeted_session(&identity, &registry, 73, None, &workers);
    writeln!(client, "{}", workspace_call(1)).unwrap();
    let waiter = gate.clone();
    tokio::task::spawn_blocking(move || waiter.await_held(1))
        .await
        .unwrap();
    writeln!(
        client,
        "{}",
        json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":1}})
    )
    .unwrap();
    // A later call is answered, so the cancellation has been settled.
    let tools_list = modern(json!(2), "tools/list", json!({}));
    writeln!(client, "{tools_list}").unwrap();
    let listed = next_reply(&mut reader);
    assert_eq!(listed["id"], 2, "the cancelled call answered: {listed}");
    gate.open();
    tokio::time::timeout(trellis::testing::HANG_BACKSTOP, async {
        while workers.live() != 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the cancelled worker did not exit");
    // The worker has exited, so the next line is the next call's reply unless
    // the cancelled call wrote one.
    let tools_list = modern(json!(3), "tools/list", json!({}));
    writeln!(client, "{tools_list}").unwrap();
    let next = next_reply(&mut reader);
    assert_eq!(next["id"], 3, "the cancelled call wrote: {next}");
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
}

/// A one-shot pause for one call ID at the coordinator's send decision.
fn hold_send_decision(
    id: i64,
) -> (
    trellis::mcp::CallHookForTests,
    std::sync::mpsc::Receiver<()>,
    std::sync::mpsc::SyncSender<()>,
) {
    let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(1);
    let (release_tx, release_rx) = std::sync::mpsc::sync_channel::<()>(1);
    let release_rx = std::sync::Mutex::new(release_rx);
    let hook = std::sync::Arc::new(move |call: &Value| {
        if call.as_i64() == Some(id) {
            let _ = entered_tx.send(());
            // A dropped sender (test failure) ends the hold.
            let _ = release_rx.lock().unwrap().recv();
        }
    });
    (hook, entered_rx, release_tx)
}

/// Signals each frame the connection's reader completes.
fn frames_read() -> (
    std::sync::Arc<dyn Fn() + Send + Sync>,
    std::sync::mpsc::Receiver<std::time::Instant>,
) {
    let (read_tx, read_rx) = std::sync::mpsc::channel();
    let read_tx = std::sync::Mutex::new(read_tx);
    let hook = std::sync::Arc::new(move || {
        let _ = read_tx.lock().unwrap().send(std::time::Instant::now());
    });
    (hook, read_rx)
}

/// Queue wait includes time spent behind a coordinator that is deciding
/// another call; the held call also rechecks its own work deadline.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn admission_wait_includes_time_behind_a_held_coordinator() {
    let temp = tempfile::tempdir().unwrap();
    let (identity, registry, runtime) = ready_registry(temp.path(), 81).await;
    let (send_decision, entered, release) = hold_send_decision(1);
    let (frame_read, read) = frames_read();
    let deadline = Duration::from_millis(300);
    // A paused call clock: call 1 reaches its send decision however loaded the
    // host is, and only the test moves time past either deadline (#869). A
    // past origin makes any accidental real-clock check fail immediately.
    runtime
        .freeze_mcp_call_clock_for_tests(std::time::Instant::now() - trellis::mcp::CALL_DEADLINE);
    let clock = runtime.clone();
    let hooks = trellis::mcp::TransportHooksForTests {
        paused_clock_for_tests: Some(std::sync::Arc::new(move || {
            clock.mcp_call_clock_now_for_tests()
        })),
        frame_read: Some(frame_read),
        send_decision: Some(send_decision),
        ..Default::default()
    };
    let (mut client, mut reader, session) =
        hooked_session(&identity, &registry, 81, Some(deadline), hooks);
    writeln!(client, "{}", workspace_call(1)).unwrap();
    read.recv_timeout(trellis::testing::HANG_BACKSTOP).unwrap();
    entered
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .expect("call 1 did not reach its send decision");
    writeln!(client, "{}", workspace_call(2)).unwrap();
    read.recv_timeout(trellis::testing::HANG_BACKSTOP).unwrap();
    runtime.advance_mcp_clock_for_tests(Duration::from_secs(10));
    release.send(()).unwrap();
    let reply = next_reply(&mut reader);
    assert_eq!(reply["id"], 1, "{reply}");
    assert_eq!(
        reply["result"]["structuredContent"]["error"]["code"],
        "deadline_exceeded"
    );
    let reply = next_reply(&mut reader);
    assert_eq!(reply["id"], 2, "{reply}");
    admission_failure(
        &reply,
        "Tool call exceeded the admission queue wait (limit 10 seconds)",
    );
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
}

/// #930: a finished answer over the response cap answers that one call with a typed
/// `response_too_large` in its resolved shape. It never ends the connection: a call in
/// flight beside it and the next call both answer normally.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_oversized_answer_is_typed_and_keeps_the_connection() {
    let temp = tempfile::tempdir().unwrap();
    let (identity, registry, _runtime) = ready_registry(temp.path(), 930).await;
    let hooks = trellis::mcp::TransportHooksForTests {
        committed_response: Some(std::sync::Arc::new(|id: &Value, response: &mut Value| {
            if id.as_i64() == Some(1) {
                response["result"]["structuredContent"]["data"]["filler"] =
                    json!("x".repeat(70_000));
            }
        })),
        ..Default::default()
    };
    let (mut client, mut reader, session) = hooked_session(&identity, &registry, 930, None, hooks);
    writeln!(client, "{}", workspace_call(1)).unwrap();
    writeln!(client, "{}", workspace_call(2)).unwrap();
    let mut replies: Vec<Value> = (0..2).map(|_| next_reply(&mut reader)).collect();
    replies.sort_by_key(|reply| reply["id"].as_i64());
    let oversized = &replies[0];
    assert_eq!(oversized["id"], 1, "{oversized}");
    assert_eq!(oversized["result"]["isError"], true, "{oversized}");
    let envelope = &oversized["result"]["structuredContent"];
    assert_eq!(
        envelope["error"]["code"], "response_too_large",
        "{oversized}"
    );
    // Not catching up: the same request answers the same, so it is not retryable.
    assert_eq!(envelope["catchingUp"], false, "{oversized}");
    assert_eq!(envelope["error"]["retryable"], false, "{oversized}");
    assert!(envelope["workspace"].is_string(), "{oversized}");
    assert!(
        envelope["error"]["currentBasis"]["indexRevision"].is_u64(),
        "{oversized}"
    );
    assert!(envelope.get("data").is_none());
    // `--text-results` carries the same failure, whole, in the text.
    let mut line = Vec::new();
    writeln!(
        trellis::mcp::text_results::TextResults::new(&mut line),
        "{oversized}"
    )
    .unwrap();
    let carried: Value = serde_json::from_slice(&line).unwrap();
    assert_eq!(
        carried["result"],
        json!({"resultType":"complete","isError":true,
            "content":[{"type":"text","text":envelope.to_string()}]})
    );
    for reply in [&replies[1], &{
        writeln!(client, "{}", workspace_call(3)).unwrap();
        next_reply(&mut reader)
    }] {
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        tool(reply, None, true);
    }
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
}

/// A search answers wholly from the snapshot it admitted, even while a newer
/// publication is pending; the next call sees the newer revision.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_search_answers_from_its_admitted_snapshot_while_a_publication_is_pending() {
    let temp = tempfile::tempdir().unwrap();
    let (identity, registry, runtime) = ready_registry(temp.path(), 84).await;
    let scheduler = runtime.browser_scheduler().unwrap();
    let worker_gate = ReadGate::default();
    let gate = ReadGate::default();
    let _release_on_failure = McpFillRelease([worker_gate.clone(), gate.clone()]);
    let held = worker_gate.clone();
    let worker_scheduler = scheduler.clone();
    let worker = tokio::task::spawn_blocking(move || {
        let _worker = worker_scheduler.hold_worker_for_tests();
        (held.hook())();
    });
    let held = worker_gate.clone();
    tokio::task::spawn_blocking(move || held.await_held(1))
        .await
        .unwrap();
    let admitted = {
        let (response, _) = runtime.evidence_response().unwrap();
        let revision = response.status().unwrap().revision;
        response.finish(()).unwrap();
        revision
    };
    runtime.set_mcp_admitted_gate_for_tests(gate.hook());
    let (mut client, mut reader, session) = socket_session(&identity, &registry, 84, None);
    let find = |id: u64, query: &str| {
        modern(
            json!(id),
            "tools/call",
            json!({"name":"trellis_search","arguments":
                {"schemaVersion":1,"query":query,"match":"name"}}),
        )
    };
    writeln!(client, "{}", find(1, "held")).unwrap();
    let waiter = gate.clone();
    tokio::task::spawn_blocking(move || waiter.await_held(1))
        .await
        .unwrap();
    // While that read holds its snapshot, change the source so the worker
    // has a newer publication pending.
    fs::write(identity.root.join("a.js"), "function moved() {}\n").unwrap();
    let event = notify::Event::new(notify::EventKind::Modify(notify::event::ModifyKind::Data(
        notify::event::DataChange::Content,
    )))
    .add_path(identity.root.join("a.js"));
    assert!(scheduler.submit_watch_event_for_tests(Ok(event)));
    assert!(scheduler.checkout_watch_pending());
    gate.open();
    let reply = next_reply(&mut reader);
    tool(&reply, None, true);
    let envelope = &reply["result"]["structuredContent"];
    assert_eq!(
        envelope["evidenceBasis"]["indexRevision"],
        json!(admitted.index_revision),
        "{reply}"
    );
    let symbols = envelope["data"]["hits"].as_array().unwrap();
    assert_eq!(symbols.len(), 1, "{reply}");
    assert_eq!(spelled_hit(&symbols[0])["name"], "held", "{reply}");
    worker_gate.open();
    worker.await.unwrap();
    // Once published, a new call answers from the newer revision.
    let newer = tokio::time::timeout(trellis::testing::HANG_BACKSTOP, async {
        for id in 2.. {
            writeln!(client, "{}", find(id, "moved")).unwrap();
            let reply = tokio::task::block_in_place(|| next_reply(&mut reader));
            let envelope = &reply["result"]["structuredContent"];
            if envelope["data"]["hits"]
                .as_array()
                .is_some_and(|s| s.len() == 1)
            {
                return reply;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        unreachable!()
    })
    .await
    .expect("the edit was never published");
    assert!(
        newer["result"]["structuredContent"]["evidenceBasis"]["indexRevision"]
            .as_u64()
            .unwrap()
            > admitted.index_revision,
        "{newer}"
    );
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
}

/// Decision 0009 §7: once read admission sampled catchingUp, a deadline
/// answer keeps the resolved shape. The clock is paused, so the deadline passes only once
/// the read is held after its admission, never before it (#197).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_deadline_after_read_admission_keeps_the_resolved_shape() {
    let temp = tempfile::tempdir().unwrap();
    let (identity, registry, runtime) = ready_registry(temp.path(), 82).await;
    let gate = ReadGate::default();
    runtime.set_mcp_admitted_gate_for_tests(gate.hook());
    let (mut client, mut reader, session) =
        hooked_session(&identity, &registry, 82, None, paused_clock_hooks(&runtime));
    writeln!(client, "{}", workspace_call(1)).unwrap();
    let waiter = gate.clone();
    tokio::task::spawn_blocking(move || waiter.await_held(1))
        .await
        .unwrap();
    // The read is still held, so only the coordinator can answer the expired call.
    let wake = modern(json!(2), "tools/list", json!({}));
    let reply = expire_held_call(&runtime, &mut client, &mut reader, &wake);
    gate.open();
    let envelope = &reply["result"]["structuredContent"];
    assert_eq!(envelope["error"]["code"], "deadline_exceeded", "{reply}");
    assert_eq!(envelope["error"]["message"], "Deadline exceeded", "{reply}");
    assert_eq!(
        envelope["workspace"],
        json!(identity.root),
        "post-admission deadline lost its resolved shape: {reply}"
    );
    assert!(envelope["catchingUp"].is_boolean(), "{reply}");
    assert!(
        envelope["error"].get("attemptedWorkspace").is_none(),
        "{reply}"
    );
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
}

/// #2143: the answer itself says how to ask for less, not only the documentation.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_callers_question_out_of_time_says_that_paths_narrows_it() {
    let temp = tempfile::tempdir().unwrap();
    let (identity, registry, runtime) = ready_registry(temp.path(), 82).await;
    let gate = ReadGate::default();
    runtime.set_mcp_admitted_gate_for_tests(gate.hook());
    let (mut client, mut reader, session) =
        hooked_session(&identity, &registry, 82, None, paused_clock_hooks(&runtime));
    let question =
        json!({"schemaVersion":1,"target":"Alpha","kind":"symbol","aspects":["callers"]});
    let call = modern(
        json!(1),
        "tools/call",
        json!({"name":"trellis_explore","arguments":question}),
    );
    writeln!(client, "{call}").unwrap();
    let waiter = gate.clone();
    tokio::task::spawn_blocking(move || waiter.await_held(1))
        .await
        .unwrap();
    // The read is still held, so only the coordinator can answer the expired call.
    let wake = modern(json!(2), "tools/list", json!({}));
    let reply = expire_held_call(&runtime, &mut client, &mut reader, &wake);
    gate.open();
    let envelope = &reply["result"]["structuredContent"];
    assert_eq!(envelope["error"]["code"], "deadline_exceeded", "{reply}");
    assert_eq!(envelope["error"]["retryable"], true, "{reply}");
    assert_eq!(
        envelope["error"]["message"],
        "Deadline exceeded. For callers of a widely used name, ask one folder at a time, for \
         example `aspects: [\"callers\"], paths: [\"src/**\"]`",
        "{reply}"
    );
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
}

/// #127 at the daemon (Decision 0009 §7): a cancel the reader completed
/// before the send decision, but has not yet published, still suppresses the
/// unsent result: the decision waits for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancel_completed_before_the_decision_wins_even_if_unpublished() {
    let temp = tempfile::tempdir().unwrap();
    let (identity, registry, _runtime) = ready_registry(temp.path(), 83).await;
    let (send_decision, entered, release) = hold_send_decision(1);
    // The reader holds the second frame (the cancel) after completing and
    // counting it, before publishing it.
    let (reader_held_tx, reader_held) = std::sync::mpsc::sync_channel(1);
    let (publish_tx, publish_rx) = std::sync::mpsc::sync_channel::<()>(1);
    let publish_rx = std::sync::Mutex::new(publish_rx);
    let frames = std::sync::atomic::AtomicUsize::new(0);
    let frame_read: std::sync::Arc<dyn Fn() + Send + Sync> = std::sync::Arc::new(move || {
        if frames.fetch_add(1, std::sync::atomic::Ordering::AcqRel) == 1 {
            let _ = reader_held_tx.send(());
            let _ = publish_rx.lock().unwrap().recv();
        }
    });
    let (waiting_tx, waiting) = std::sync::mpsc::sync_channel(4);
    let settle_waiting: std::sync::Arc<dyn Fn() + Send + Sync> = std::sync::Arc::new(move || {
        let _ = waiting_tx.try_send(());
    });
    let hooks = trellis::mcp::TransportHooksForTests {
        frame_read: Some(frame_read),
        send_decision: Some(send_decision),
        settle_waiting: Some(settle_waiting),
        ..Default::default()
    };
    let (mut client, reader, session) = hooked_session(&identity, &registry, 83, None, hooks);
    let replies = {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut reader = reader;
        std::thread::spawn(move || {
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    break;
                }
                let _ = tx.send(serde_json::from_str::<Value>(&line).unwrap());
            }
        });
        rx
    };
    writeln!(client, "{}", workspace_call(1)).unwrap();
    entered
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .expect("call 1 did not reach its send decision");
    writeln!(
        client,
        "{}",
        json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":1}})
    )
    .unwrap();
    reader_held
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .expect("the reader did not complete the cancel");
    release.send(()).unwrap();
    // The decision must wait for the completed cancel: it is never answered.
    let deadline = std::time::Instant::now() + trellis::testing::HANG_BACKSTOP;
    loop {
        if waiting.try_recv().is_ok() {
            break;
        }
        if let Ok(reply) = replies.try_recv() {
            panic!("decided without the completed cancel: {reply}");
        }
        assert!(std::time::Instant::now() < deadline, "no decision");
        std::thread::sleep(Duration::from_millis(1));
    }
    publish_tx.send(()).unwrap();
    writeln!(client, "{}", modern(json!(2), "tools/list", json!({}))).unwrap();
    let next = replies
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .unwrap();
    assert_eq!(next["id"], 2, "the cancelled call was answered: {next}");
    // The reply thread holds a clone: end input explicitly, then close ours.
    client.shutdown(std::net::Shutdown::Both).unwrap();
    drop(client);
    session.join().unwrap().unwrap();
}

/// Application validation precedes admission, and the 17th outstanding
/// non-call request still gets -32000 too_many_requests.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn over_bound_requests_are_refused_after_validation() {
    let temp = tempfile::tempdir().unwrap();
    let (identity, registry, runtime) = ready_registry(temp.path(), 84).await;
    let (send_decision, entered, release) = hold_send_decision(1);
    let (frame_read, read) = frames_read();
    let hooks = trellis::mcp::TransportHooksForTests {
        frame_read: Some(frame_read),
        send_decision: Some(send_decision),
        ..Default::default()
    };
    let (mut client, mut reader, session) = hooked_session(&identity, &registry, 84, None, hooks);
    writeln!(client, "{}", workspace_call(1)).unwrap();
    read.recv_timeout(trellis::testing::HANG_BACKSTOP).unwrap();
    entered
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .expect("call 1 did not reach its send decision");
    // Held reads keep calls 2..5 outstanding once dispatched.
    let gate = ReadGate::default();
    runtime.set_mcp_read_gate_for_tests(gate.hook());
    let mut burst = String::new();
    for id in 2..=5 {
        burst.push_str(&format!("{}\n", workspace_call(id)));
    }
    burst.push_str(&format!(
        "{}\n",
        modern(
            json!(6),
            "tools/call",
            json!({"name":"trellis_explore","arguments":{}})
        )
    ));
    for id in 101..=117 {
        burst.push_str(&format!("{}\n", modern(json!(id), "tools/list", json!({}))));
    }
    client.write_all(burst.as_bytes()).unwrap();
    // Every burst frame is complete before the decision: one fence handles
    // them all, so 17 non-call requests are live at once.
    for _ in 0..burst.lines().count() {
        read.recv_timeout(trellis::testing::HANG_BACKSTOP).unwrap();
    }
    release.send(()).unwrap();
    let mut seen = std::collections::BTreeMap::new();
    while !(seen.contains_key("6") && seen.contains_key("117")) {
        let reply = next_reply(&mut reader);
        seen.insert(reply["id"].to_string(), reply);
    }
    gate.open();
    let invalid = &seen["6"]["result"]["structuredContent"];
    assert_eq!(
        invalid["error"]["code"], "invalid_request",
        "validation lost to capacity: {invalid}"
    );
    let seventeenth = &seen["117"];
    assert_eq!(seventeenth["error"]["code"], -32000, "{seventeenth}");
    assert_eq!(seventeenth["error"]["data"]["code"], "too_many_requests");
    assert_eq!(
        seventeenth["error"]["message"],
        "Too many outstanding requests on this connection (limit 16)"
    );
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
}

/// Decision 0009 §7: an immediate call outcome still unsent at the deadline
/// answers deadline_exceeded.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_immediate_outcome_unsent_at_the_deadline_expires() {
    let temp = tempfile::tempdir().unwrap();
    let (identity, registry, _runtime) = ready_registry(temp.path(), 85).await;
    let deadline = Duration::from_millis(300);
    let (frame_read, read) = frames_read();
    let (entered_tx, entered) = std::sync::mpsc::sync_channel(1);
    let (release_tx, release_rx) = std::sync::mpsc::sync_channel::<()>(1);
    let release_rx = std::sync::Mutex::new(release_rx);
    let hooks = trellis::mcp::TransportHooksForTests {
        frame_read: Some(frame_read),
        immediate_decision: Some(std::sync::Arc::new(move |_: &Value| {
            let _ = entered_tx.send(());
            let _ = release_rx.lock().unwrap().recv();
        })),
        ..Default::default()
    };
    let (mut client, mut reader, session) =
        hooked_session(&identity, &registry, 85, Some(deadline), hooks);
    writeln!(
        client,
        "{}",
        modern(
            json!(1),
            "tools/call",
            json!({"name":"trellis_explore","arguments":{}})
        )
    )
    .unwrap();
    let accepted = read.recv_timeout(trellis::testing::HANG_BACKSTOP).unwrap();
    entered
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .unwrap();
    tokio::time::sleep_until((accepted + deadline).into()).await;
    release_tx.send(()).unwrap();
    let reply = next_reply(&mut reader);
    assert_eq!(
        reply["result"]["structuredContent"]["error"]["code"], "deadline_exceeded",
        "an unsent outcome survived its deadline: {reply}"
    );
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
}

fn cancel_frame(id: i64) -> Value {
    json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":id}})
}

/// Decision 0009 §7: capacity counts live calls only. With eight calls held,
/// cancelling one lets the ninth call in the same burst start.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_ninth_call_after_a_cancellation_is_admitted() {
    let temp = tempfile::tempdir().unwrap();
    let (identity, registry, runtime) = ready_registry(temp.path(), 86).await;
    let gate = ReadGate::default();
    runtime.set_mcp_read_gate_for_tests(gate.hook());
    let (mut client, mut reader, session) = socket_session(&identity, &registry, 86, None);
    for id in 1..=ACTIVE_CALLS {
        writeln!(client, "{}", workspace_call(id)).unwrap();
    }
    let waiter = gate.clone();
    tokio::task::spawn_blocking(move || waiter.await_held(ACTIVE_CALLS as usize))
        .await
        .unwrap();
    write!(
        client,
        "{}\n{}\n",
        cancel_frame(1),
        workspace_call(FIRST_WAITING_CALL)
    )
    .unwrap();
    // The ninth call reaches its read: admitted, not refused.
    let waiter = gate.clone();
    tokio::task::spawn_blocking(move || waiter.await_held(FIRST_WAITING_CALL as usize))
        .await
        .unwrap();
    gate.open();
    let mut answered: Vec<i64> = (0..ACTIVE_CALLS)
        .map(|_| {
            let reply = next_reply(&mut reader);
            assert!(
                reply["result"]["structuredContent"]["data"].is_object(),
                "{reply}"
            );
            reply["id"].as_i64().unwrap()
        })
        .collect();
    answered.sort_unstable();
    assert_eq!(answered, (2..=FIRST_WAITING_CALL).collect::<Vec<_>>());
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
}

/// Decision 0009 §7 / T00: a sustained stream of invalid calls is answered
/// invalid_request, each fence handles a bounded batch, and a call's reply
/// is decided while the stream continues.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn continuous_invalid_calls_stay_bounded_and_a_due_reply_is_decided() {
    let temp = tempfile::tempdir().unwrap();
    let (identity, registry, runtime) = ready_registry(temp.path(), 88).await;
    let gate = ReadGate::default();
    runtime.set_mcp_read_gate_for_tests(gate.hook());
    let largest = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let observed = largest.clone();
    let hooks = trellis::mcp::TransportHooksForTests {
        fence_handled: Some(std::sync::Arc::new(move |handled| {
            observed.fetch_max(handled, std::sync::atomic::Ordering::AcqRel);
        })),
        ..Default::default()
    };
    let (client, reader, session) = hooked_session(&identity, &registry, 88, None, hooks);
    let mut writer = client.try_clone().unwrap();
    writeln!(writer, "{}", workspace_call(0)).unwrap();
    let waiter = gate.clone();
    tokio::task::spawn_blocking(move || waiter.await_held(1))
        .await
        .unwrap();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flooding = stop.clone();
    let flood = std::thread::spawn(move || {
        let mut id = 1_000;
        while !flooding.load(std::sync::atomic::Ordering::Acquire) {
            let invalid = modern(
                json!(id),
                "tools/call",
                json!({"name":"trellis_explore","arguments":{}}),
            );
            if writeln!(writer, "{invalid}").is_err() {
                break;
            }
            id += 1;
        }
        id - 1_000
    });
    // Let the stream run, then release the held call while it continues.
    let mut reader = reader;
    let mut invalid = 0;
    while invalid < 2_000 {
        let reply = next_reply(&mut reader);
        assert_eq!(
            reply["result"]["structuredContent"]["error"]["code"], "invalid_request",
            "{reply}"
        );
        invalid += 1;
    }
    gate.open();
    loop {
        let reply = next_reply(&mut reader);
        if reply["id"] == 0 {
            assert!(
                reply["result"]["structuredContent"]["data"].is_object(),
                "{reply}"
            );
            break;
        }
    }
    // This side stops reading now: end the connection first, so a flood
    // write blocked behind unread replies fails instead of waiting forever.
    stop.store(true, std::sync::atomic::Ordering::Release);
    // The server can close first after deciding the due reply.
    if let Err(error) = client.shutdown(std::net::Shutdown::Both) {
        assert_eq!(error.kind(), std::io::ErrorKind::NotConnected);
    }
    let sent = flood.join().unwrap();
    // The reader proves exactly 2,000 replies; the flood may stop at that count.
    assert!(sent >= 2_000);
    let largest = largest.load(std::sync::atomic::Ordering::Acquire);
    assert!(
        largest <= 66,
        "a fence handled {largest} requests: not bounded by the input channel"
    );
    drop(reader);
    drop(client);
    // Replies to flood requests may still be unwritten when the client goes:
    // a hang-up ends the session cleanly.
    session.join().unwrap().unwrap();
}

/// A finished call's result never waits for the client's input: with the
/// coordinator held and the input window full of frames, the worker still
/// hands its result over.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_worker_result_never_waits_for_client_input() {
    let temp = tempfile::tempdir().unwrap();
    let (identity, registry, runtime) = ready_registry(temp.path(), 89).await;
    let gate = ReadGate::default();
    runtime.set_mcp_read_gate_for_tests(gate.hook());
    let (frame_read, read) = frames_read();
    let (held_tx, held) = std::sync::mpsc::sync_channel(1);
    let (release_tx, release_rx) = std::sync::mpsc::sync_channel::<()>(1);
    let release_rx = std::sync::Mutex::new(release_rx);
    let (done_tx, done) = std::sync::mpsc::sync_channel(4);
    let hooks = trellis::mcp::TransportHooksForTests {
        frame_read: Some(frame_read),
        // Hold the coordinator at call 2's decision.
        immediate_decision: Some(std::sync::Arc::new(move |id: &Value| {
            if id == &json!(2) {
                let _ = held_tx.send(());
                let _ = release_rx.lock().unwrap().recv();
            }
        })),
        worker_done: Some(std::sync::Arc::new(move || {
            let _ = done_tx.try_send(());
        })),
        ..Default::default()
    };
    let (mut client, mut reader, session) = hooked_session(&identity, &registry, 89, None, hooks);
    writeln!(client, "{}", workspace_call(1)).unwrap();
    let waiter = gate.clone();
    tokio::task::spawn_blocking(move || waiter.await_held(1))
        .await
        .unwrap();
    writeln!(client, "{}", workspace_call(2)).unwrap();
    held.recv_timeout(trellis::testing::HANG_BACKSTOP).unwrap();
    // Fill the input window while the coordinator is held.
    let mut burst = String::new();
    for id in 100..140 {
        burst.push_str(&format!("{}\n", modern(json!(id), "tools/list", json!({}))));
    }
    client.write_all(burst.as_bytes()).unwrap();
    for _ in 0..34 {
        read.recv_timeout(trellis::testing::HANG_BACKSTOP).unwrap();
    }
    // Call 1 finishes: its result is handed over without the coordinator.
    gate.open();
    done.recv_timeout(trellis::testing::HANG_BACKSTOP)
        .expect("the worker's result waited for client input");
    release_tx.send(()).unwrap();
    let mut seen = std::collections::BTreeSet::new();
    while !seen.contains(&1) {
        let reply = next_reply(&mut reader);
        seen.insert(reply["id"].as_i64().unwrap());
    }
    // Close every client handle: replies still being written then fail at
    // once. A shutdown alone need not unblock a full macOS socket buffer.
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
}

/// A client that hangs up while its reply is being written ends the session
/// cleanly (Ok): the write after the decision meets a closed peer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_hang_up_ends_the_session_cleanly() {
    let temp = tempfile::tempdir().unwrap();
    let (identity, registry, _runtime) = ready_registry(temp.path(), 90).await;
    let finished = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let marked = finished.clone();
    let (at_write_tx, at_write) = std::sync::mpsc::sync_channel(1);
    let (closed_tx, closed_rx) = std::sync::mpsc::sync_channel::<()>(1);
    let closed_rx = std::sync::Mutex::new(closed_rx);
    let hooks = trellis::mcp::TransportHooksForTests {
        send_decision: Some(std::sync::Arc::new(move |_: &Value| {
            marked.store(true, std::sync::atomic::Ordering::Release);
        })),
        // After the fence that decides call 1, before its reply is written.
        fence_handled: Some(std::sync::Arc::new(move |_| {
            if finished.swap(false, std::sync::atomic::Ordering::AcqRel) {
                let _ = at_write_tx.send(());
                let _ = closed_rx.lock().unwrap().recv();
            }
        })),
        ..Default::default()
    };
    let (mut client, reader, session) = hooked_session(&identity, &registry, 90, None, hooks);
    writeln!(client, "{}", workspace_call(1)).unwrap();
    at_write
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .expect("call 1 was never decided");
    drop(reader);
    drop(client);
    closed_tx.send(()).unwrap();
    let ended = tokio::task::spawn_blocking(move || session.join().unwrap())
        .await
        .unwrap();
    assert!(
        ended.is_ok(),
        "a client hang-up failed the session: {ended:?}"
    );
}

/// Publish an index for a fresh checkout with `files`, leaving it inactive.
pub(crate) fn published_inactive_checkout(
    temp: &std::path::Path,
    files: &[(&str, &str)],
) -> (
    trellis::store::topology::WorkspaceIdentity,
    trellis::store::topology::TopologyRoots,
) {
    let files: Vec<(&str, &[u8])> = files
        .iter()
        .map(|(path, text)| (*path, text.as_bytes()))
        .collect();
    published_inactive_checkout_bytes(temp, &files)
}

/// [`published_inactive_checkout`] of files given as bytes, such as a source that is not
/// UTF-8 (#1688).
pub(crate) fn published_inactive_checkout_bytes(
    temp: &std::path::Path,
    files: &[(&str, &[u8])],
) -> (
    trellis::store::topology::WorkspaceIdentity,
    trellis::store::topology::TopologyRoots,
) {
    use trellis::store::{
        Store,
        topology::{TopologyRoots, WorkspaceIdentity},
    };
    let root = checkout(temp);
    for (path, text) in files {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let identity = WorkspaceIdentity::discover(Some(&root), &root)
        .unwrap()
        .attach_marker()
        .unwrap();
    let store = trellis::testing::retry_admission(|| Store::open_for_tests(temp, &root));
    store.mcp_prepare_virgin_queue_for_tests().unwrap();
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (graph, native, capture) = trellis::indexer::index_workspace_bundle(
        &trellis::indexer::IndexOptions::new(root.clone()),
        store.root_id(),
        &cancel,
        |_| {},
    )
    .unwrap();
    let writer = store.publication_for_tests().unwrap();
    store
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
    drop(store);
    let topology = TopologyRoots::isolated_for_tests(temp.join("cache"), temp.join("data"));
    (identity, topology)
}

/// Send one tool call over a daemon socket session and return its reply.
fn one_socket_call(
    identity: trellis::store::topology::WorkspaceIdentity,
    registry: trellis::daemon::registry::CheckoutRegistry,
    session_id: u64,
    deadline: Duration,
    tool_name: &str,
    arguments: Value,
) -> Value {
    use std::os::unix::net::UnixStream;
    let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
    let (mut client, server) = UnixStream::pair().unwrap();
    client
        .set_read_timeout(Some(trellis::testing::HANG_BACKSTOP))
        .unwrap();
    let daemon_handle = tokio::runtime::Handle::current();
    let session = std::thread::spawn(move || {
        trellis::mcp::run_socket(
            trellis::mcp::OpenedWorkspace::new(identity)
                .with_call_deadline_for_tests(deadline)
                .with_call_workers_for_tests(Default::default()),
            server,
            registry,
            session_id,
            daemon_handle,
        )
    });
    writeln!(
        client,
        "{}",
        modern(
            json!(7),
            "tools/call",
            json!({"name":tool_name,"arguments":arguments})
        )
    )
    .unwrap();
    let mut reader = BufReader::new(client.try_clone().unwrap());
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
    serde_json::from_str(&line).unwrap()
}

/// Contention while a call starts a cold checkout is retried as contention
/// until the call deadline, never reported as `store_unavailable`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_cold_start_contention_retries_until_the_deadline() {
    use trellis::daemon::registry::CheckoutRegistry;
    let temp = tempfile::tempdir().unwrap();
    let (identity, topology) =
        published_inactive_checkout(temp.path(), &[("a.js", "function Alpha() {}\n")]);
    // Another process holds the index while the call opens it.
    let holder = rusqlite::Connection::open(topology.index_db(&identity)).unwrap();
    holder.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let mut registry = CheckoutRegistry::with_roots(topology);
    registry.attach_launch(311, &identity).unwrap();
    let reply = one_socket_call(
        identity,
        registry,
        311,
        Duration::from_millis(300),
        "trellis_search",
        json!({"schemaVersion":1,"query":"Alpha","match":"name"}),
    );
    // Still busy at the deadline: the call never admitted a read.
    tool(&reply, Some("deadline_exceeded"), true);
    let envelope = &reply["result"]["structuredContent"];
    assert_eq!(
        envelope["error"]["attemptedWorkspace"]["kind"], "path",
        "{reply}"
    );
    holder.execute_batch("ROLLBACK").unwrap();
}

/// A deadline reached before read admission answers in the pre-resolution
/// shape (Decision 0009), as the connection's own timer would.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_deadline_before_read_admission_uses_the_pre_resolution_shape() {
    use trellis::daemon::registry::CheckoutRegistry;
    let temp = tempfile::tempdir().unwrap();
    let (identity, topology) =
        published_inactive_checkout(temp.path(), &[("a.js", "function Alpha() {}\n")]);
    let mut registry = CheckoutRegistry::with_roots(topology);
    registry.attach_launch(312, &identity).unwrap();
    let runtime = registry.activate(&identity.root_key).unwrap();
    // Before the read is admitted, move the call's clock past its deadline.
    let advanced = runtime.clone();
    runtime.set_mcp_read_hook_for_tests(move || {
        advanced.advance_mcp_clock_for_tests(Duration::from_secs(60));
    });
    let reply = one_socket_call(
        identity,
        registry,
        312,
        trellis::mcp::CALL_DEADLINE,
        "trellis_search",
        json!({"schemaVersion":1,"query":"Alpha","match":"name"}),
    );
    tool(&reply, Some("deadline_exceeded"), true);
    let envelope = &reply["result"]["structuredContent"];
    assert_eq!(
        envelope["error"]["attemptedWorkspace"]["kind"], "path",
        "{reply}"
    );
    assert!(envelope.get("workspace").is_none(), "{reply}");
    assert!(envelope.get("catchingUp").is_none(), "{reply}");
}

/// #156, relaxed by #261: find validates the coverage tuple of each hydrated
/// hit only. A corrupt row in a document no hit reaches no longer fails a
/// zero-hit query or a hit elsewhere; a hit on the corrupt document fails as
/// store_unavailable, never a successful answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_find_corrupt_scope_row_fails_only_when_hydrated() {
    use trellis::daemon::registry::CheckoutRegistry;
    use trellis::store::{
        Store,
        topology::{TopologyRoots, WorkspaceIdentity},
    };
    for query in ["no_such_name", "Alpha", "Beta"] {
        let temp = tempfile::tempdir().unwrap();
        let root = checkout(temp.path());
        fs::write(root.join("a.js"), "function Alpha() {}\n").unwrap();
        fs::write(root.join("b.js"), "function Beta() {}\n").unwrap();
        let store = trellis::testing::retry_admission(|| Store::open_for_tests(temp.path(), &root));
        store.mcp_prepare_virgin_queue_for_tests().unwrap();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (graph, native, capture) = trellis::indexer::index_workspace_bundle(
            &trellis::indexer::IndexOptions::new(root.clone()),
            store.root_id(),
            &cancel,
            |_| {},
        )
        .unwrap();
        let writer = store.publication_for_tests().unwrap();
        store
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
        let response = store.evidence_response().unwrap();
        assert!(
            response
                .mcp_find_in("no_such_name", 20, None, None)
                .unwrap()
                .symbols
                .is_empty()
        );
        assert_eq!(
            response
                .mcp_find_in("Alpha", 20, None, None)
                .unwrap()
                .symbols
                .len(),
            1
        );
        response.finish(()).unwrap();
        drop(response);
        let identity = WorkspaceIdentity::discover(Some(&root), &root)
            .unwrap()
            .attach_marker()
            .unwrap();
        let topology =
            TopologyRoots::isolated_for_tests(temp.path().join("cache"), temp.path().join("data"));
        let mut registry = CheckoutRegistry::with_roots(topology);
        registry.attach_launch(2621, &identity).unwrap();
        let runtime = registry.activate(&identity.root_key).unwrap();
        tokio::time::timeout(trellis::testing::HANG_BACKSTOP, async {
            loop {
                if let Ok((response, catching_up)) = runtime.evidence_response()
                    && response.finish(()).is_ok()
                    && !catching_up
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("runtime did not finish valid startup before corruption");
        let scheduler = runtime.browser_scheduler().unwrap();
        let _worker = scheduler.hold_worker_for_tests();
        // Only b.js's tuple becomes inconsistent (unselected yet "failed").
        let writer = store.publication_for_tests().unwrap();
        store
            .mcp_set_coverage_for_tests(&writer, "b.js", false, "failed")
            .unwrap();
        drop(writer);
        let response = store.evidence_response().unwrap();
        if query != "Beta" {
            let found = response
                .mcp_find_in(query, 20, None, None)
                .unwrap_or_else(|error| panic!("{query}: {error:#}"));
            assert_eq!(
                found.symbols.len(),
                usize::from(query == "Alpha"),
                "{query}"
            );
            assert_eq!(found.scope[3], [1, 1, 0, 0, 1], "{query}");
            response.finish(()).unwrap();
            continue;
        }
        let error = response
            .mcp_find_in(query, 20, None, None)
            .map(|_| ())
            .unwrap_err();
        let reason = format!("{error:#}");
        assert!(
            reason.contains("store_unavailable: inconsistent native coverage tuple"),
            "{query}: {reason}"
        );
        drop(response);
        let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
        let (mut client, mut reader, session) = socket_session(&identity, &registry, 2621, None);
        writeln!(
            client,
            "{}",
            modern(
                json!(1),
                "tools/call",
                json!({
                    "name":"trellis_search", "arguments":{"schemaVersion":1,"query":query,"match":"name"}
                })
            )
        )
        .unwrap();
        let reply = next_reply(&mut reader);
        tool(&reply, Some("store_unavailable"), true);
        let envelope = &reply["result"]["structuredContent"];
        assert!(envelope.get("data").is_none(), "{query}: {reply}");
        assert!(
            envelope["error"]["currentBasis"].is_null(),
            "{query}: {reply}"
        );
        assert!(
            runtime.evidence_response().is_err(),
            "tool boundary did not latch recovery: {query}"
        );
        drop(reader);
        drop(client);
        session.join().unwrap().unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_find_required_rows_and_coverage_fail_closed() {
    use trellis::daemon::registry::CheckoutRegistry;
    use trellis::store::{
        Store,
        topology::{TopologyRoots, WorkspaceIdentity},
    };
    // A well-formed but wrong content hash is trusted on read (#261).
    for fault in ["invalid_coverage", "missing_scope", "missing_header"] {
        let temp = tempfile::tempdir().unwrap();
        let root = checkout(temp.path());
        fs::write(root.join("a.js"), "function Alpha() {}\n").unwrap();
        let store = trellis::testing::retry_admission(|| Store::open_for_tests(temp.path(), &root));
        store.mcp_prepare_virgin_queue_for_tests().unwrap();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (graph, native, capture) = trellis::indexer::index_workspace_bundle(
            &trellis::indexer::IndexOptions::new(root.clone()),
            store.root_id(),
            &cancel,
            |_| {},
        )
        .unwrap();
        let writer = store.publication_for_tests().unwrap();
        store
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
        let response = store.evidence_response().unwrap();
        let valid = response
            .mcp_find_in("Alpha", 20, None, None)
            .unwrap_or_else(|error| panic!("fixture find: {error}"));
        assert!(
            !valid.symbols.is_empty(),
            "fixture must prove a selected hit"
        );
        response.finish(()).unwrap();
        drop(response);
        let writer = store.publication_for_tests().unwrap();
        if fault == "invalid_coverage" {
            store
                .mcp_set_coverage_for_tests(&writer, "a.js", false, "failed")
                .unwrap();
        } else {
            store.mcp_corrupt_find_for_tests(&writer, fault).unwrap();
        }
        drop(writer);
        let response = store.evidence_response().unwrap();
        assert!(
            response.mcp_find_in("Alpha", 20, None, None).is_err(),
            "{fault} must fail as a whole without partial find evidence"
        );
        drop(response);
        drop(store);
        if fault == "invalid_coverage" {
            let identity = WorkspaceIdentity::discover(Some(&root), &root)
                .unwrap()
                .attach_marker()
                .unwrap();
            let topology = TopologyRoots::isolated_for_tests(
                temp.path().join("cache"),
                temp.path().join("data"),
            );
            let mut registry = CheckoutRegistry::with_roots(topology);
            registry.attach_launch(292, &identity).unwrap();
            let (entered_tx, entered_rx) = mpsc::sync_channel(1);
            let (release_tx, release_rx) = mpsc::sync_channel(1);
            let release_rx = std::sync::Mutex::new(release_rx);
            registry.set_next_startup_hook_for_tests(std::sync::Arc::new(move || {
                entered_tx.send(()).unwrap();
                release_rx
                    .lock()
                    .unwrap()
                    .recv_timeout(trellis::testing::HANG_BACKSTOP)
                    .unwrap();
            }));
            let _runtime = registry.activate(&identity.root_key).unwrap();
            entered_rx
                .recv_timeout(trellis::testing::HANG_BACKSTOP)
                .unwrap();
            let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
            let (mut client, mut reader, session) = socket_session(&identity, &registry, 292, None);
            writeln!(client, "{}", modern(json!(1), "tools/call", json!({
                "name":"trellis_search","arguments":{"schemaVersion":1,"query":"Alpha","match":"name"}
            }))).unwrap();
            let reply = next_reply(&mut reader);
            tool(&reply, Some("store_unavailable"), true);
            assert!(reply["result"]["structuredContent"]["data"].is_null());
            release_tx.send(()).unwrap();
            drop(reader);
            drop(client);
            session.join().unwrap().unwrap();
        }
    }
}

fn linked_find_registry(
    temp: &Path,
    session: u64,
) -> (
    trellis::store::topology::WorkspaceIdentity,
    PathBuf,
    std::sync::Arc<tokio::sync::Mutex<trellis::daemon::registry::CheckoutRegistry>>,
    std::sync::Arc<trellis::daemon::registry::CheckoutRuntime>,
) {
    use trellis::daemon::registry::CheckoutRegistry;
    use trellis::store::{
        Store,
        topology::{TopologyRoots, WorkspaceIdentity},
    };
    let (main, linked) = git_linked_fixture(temp);
    fs::write(linked.join("a.js"), "function held() {}\n").unwrap();
    let identity = WorkspaceIdentity::discover(Some(&main), &main)
        .unwrap()
        .attach_marker()
        .unwrap();
    let selected = WorkspaceIdentity::discover(Some(&linked), &linked)
        .unwrap()
        .attach_marker()
        .unwrap();
    let store = trellis::testing::retry_admission(|| Store::open_for_tests(temp, &linked));
    store.mcp_prepare_virgin_queue_for_tests().unwrap();
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (graph, native, capture) = trellis::indexer::index_workspace_bundle(
        &trellis::indexer::IndexOptions::new(linked.clone()),
        store.root_id(),
        &cancel,
        |_| {},
    )
    .unwrap();
    let writer = store.publication_for_tests().unwrap();
    store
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
    drop(store);
    let topology = TopologyRoots::isolated_for_tests(temp.join("cache"), temp.join("data"));
    let mut registry = CheckoutRegistry::with_roots(topology);
    registry.attach_launch(session, &identity).unwrap();
    registry.select(session, &identity, &linked).unwrap();
    let runtime = registry.activate(&selected.root_key).unwrap();
    (
        identity,
        linked,
        std::sync::Arc::new(tokio::sync::Mutex::new(registry)),
        runtime,
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_find_linked_selected_success_cancel_and_final_root() {
    let temp = tempfile::tempdir().unwrap();
    let (identity, linked, registry, runtime) = linked_find_registry(temp.path(), 291);
    let (mut client, mut reader, session) = socket_session(&identity, &registry, 291, None);
    let selected_call = |id: i64| {
        modern(
            json!(id),
            "tools/call",
            json!({
                "name":"trellis_search",
                "arguments":{"schemaVersion":1,"workspace":linked,"query":"held","match":"name"}
            }),
        )
    };
    writeln!(client, "{}", selected_call(1)).unwrap();
    let reply = next_reply(&mut reader);
    tool(&reply, None, true);
    let envelope = &reply["result"]["structuredContent"];
    assert_eq!(envelope["workspace"], json!(linked), "{reply}");
    assert!(envelope["catchingUp"].is_boolean());
    assert_eq!(spelled_hit(&envelope["data"]["hits"][0])["name"], "held");
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();

    let cancel_gate = ReadGate::default();
    runtime.set_mcp_admitted_gate_for_tests(cancel_gate.hook());
    let (read_tx, read_rx) = mpsc::sync_channel(1);
    let frames = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let frame_count = frames.clone();
    let hooks = trellis::mcp::TransportHooksForTests {
        frame_read: Some(std::sync::Arc::new(move || {
            if frame_count.fetch_add(1, std::sync::atomic::Ordering::AcqRel) == 1 {
                let _ = read_tx.try_send(());
            }
        })),
        ..Default::default()
    };
    let (mut client, mut reader, session) = hooked_session(&identity, &registry, 291, None, hooks);
    writeln!(client, "{}", selected_call(4)).unwrap();
    let waiter = cancel_gate.clone();
    tokio::task::spawn_blocking(move || waiter.await_held(1))
        .await
        .unwrap();
    writeln!(
        client,
        "{}",
        json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":4}})
    )
    .unwrap();
    read_rx
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .unwrap();
    cancel_gate.open();
    writeln!(client, "{}", modern(json!(5), "tools/list", json!({}))).unwrap();
    let reply = next_reply(&mut reader);
    assert_eq!(
        reply["id"], 5,
        "cancelled W2 selected call emitted evidence: {reply}"
    );
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();

    let final_gate = ReadGate::default();
    runtime.set_mcp_admitted_gate_for_tests(final_gate.hook());
    let (mut client, mut reader, session) = socket_session(&identity, &registry, 291, None);
    writeln!(client, "{}", selected_call(3)).unwrap();
    let waiter = final_gate.clone();
    tokio::task::spawn_blocking(move || waiter.await_held(1))
        .await
        .unwrap();
    fs::rename(&linked, temp.path().join("moved-linked")).unwrap();
    final_gate.open();
    let reply = next_reply(&mut reader);
    tool(&reply, Some("root_changed"), true);
    assert_eq!(
        reply["result"]["structuredContent"]["workspace"],
        json!(linked),
        "{reply}"
    );
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
}

#[test]
fn mcp_find_null_name_and_id_byte_ties_are_ranked() {
    use trellis::store::Store;
    let temp = tempfile::tempdir().unwrap();
    let root = checkout(temp.path());
    fs::write(root.join("a.js"), "function Alpha() {}\n").unwrap();
    fs::write(root.join("b.js"), "function Beta() {}\n").unwrap();
    let store = trellis::testing::retry_admission(|| Store::open_for_tests(temp.path(), &root));
    store.mcp_prepare_virgin_queue_for_tests().unwrap();
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (graph, native, capture) = trellis::indexer::index_workspace_bundle(
        &trellis::indexer::IndexOptions::new(root.clone()),
        store.root_id(),
        &cancel,
        |_| {},
    )
    .unwrap();
    let writer = store.publication_for_tests().unwrap();
    store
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
    let response = store.evidence_response().unwrap();
    let result = response
        .mcp_find_in("sid:v1:", 50, None, None)
        .unwrap_or_else(|error| panic!("ID find: {error:#}"));
    assert!(result.symbols.len() >= 4);
    assert!(
        result.symbols[0].declaration.name.is_none(),
        "null name precedes named ID matches"
    );
    let nulls: Vec<_> = result
        .symbols
        .iter()
        .take_while(|symbol| symbol.declaration.name.is_none())
        .map(|symbol| symbol.declaration.syntax_id.as_str())
        .collect();
    assert!(nulls.len() >= 2, "one unnamed module per source document");
    assert!(
        nulls
            .windows(2)
            .all(|ids| ids[0].as_bytes() <= ids[1].as_bytes())
    );
    assert!(
        result
            .symbols
            .iter()
            .skip(nulls.len())
            .any(|symbol| symbol.declaration.name.is_some())
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_find_cold_coordinator_admits_prior_head_only_under_configured_roots() {
    use trellis::daemon::registry::CheckoutRegistry;
    use trellis::store::{
        Store,
        topology::{TopologyRoots, WorkspaceIdentity},
    };
    let temp = tempfile::tempdir().unwrap();
    let root = checkout(temp.path());
    fs::write(root.join("a.js"), "function Alpha() {}\n").unwrap();
    let identity = WorkspaceIdentity::discover(Some(&root), &root)
        .unwrap()
        .attach_marker()
        .unwrap();
    let topology =
        TopologyRoots::isolated_for_tests(temp.path().join("cache"), temp.path().join("data"));
    let registry = CheckoutRegistry::with_roots(topology);
    let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
    let call = |id: i64| {
        modern(
            json!(id),
            "tools/call",
            json!({
                "name":"trellis_search","arguments":{"schemaVersion":1,"query":"Alpha","match":"name"}
            }),
        )
    };
    let store = trellis::testing::retry_admission(|| Store::open_for_tests(temp.path(), &root));
    store.mcp_prepare_virgin_queue_for_tests().unwrap();
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (graph, native, capture) = trellis::indexer::index_workspace_bundle(
        &trellis::indexer::IndexOptions::new(root.clone()),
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
    drop(store);
    let (entered_tx, entered_rx) = mpsc::sync_channel(1);
    let (release_tx, release_rx) = mpsc::sync_channel(1);
    let release_rx = std::sync::Mutex::new(release_rx);
    {
        let mut registry = registry.lock().await;
        registry.attach_launch(294, &identity).unwrap();
        assert!(registry.runtime(&identity.root_key).is_none());
        registry.set_next_startup_hook_for_tests(std::sync::Arc::new(move || {
            entered_tx.send(()).unwrap();
            release_rx
                .lock()
                .unwrap()
                .recv_timeout(trellis::testing::HANG_BACKSTOP)
                .unwrap();
        }));
    }
    let (mut client, mut reader, session) = socket_session(&identity, &registry, 294, None);
    writeln!(client, "{}", call(2)).unwrap();
    entered_rx
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .unwrap();
    let reply = next_reply(&mut reader);
    tool(&reply, None, true);
    let envelope = &reply["result"]["structuredContent"];
    assert_eq!(envelope["catchingUp"], true);
    assert_eq!(spelled_hit(&envelope["data"]["hits"][0])["name"], "Alpha");
    assert_eq!(
        envelope["evidenceBasis"],
        json!({
            "indexGeneration":pin.index_generation.to_string(),"indexRevision":pin.index_revision
        })
    );
    release_tx.send(()).unwrap();
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_find_linked_selected_deadline_after_admission_keeps_resolved_shape() {
    let temp = tempfile::tempdir().unwrap();
    let (identity, linked, registry, runtime) = linked_find_registry(temp.path(), 295);
    let gate = ReadGate::default();
    runtime.set_mcp_admitted_gate_for_tests(gate.hook());
    // Only W2 consumes this injected contention. The call cannot finish while
    // the post-admission gate holds its selected read.
    runtime.mcp_busy_reads_for_tests(1).unwrap();
    let (mut client, mut reader, session) = socket_session(&identity, &registry, 295, None);
    writeln!(
        client,
        "{}",
        modern(
            json!(1),
            "tools/call",
            json!({
                "name":"trellis_search",
                "arguments":{"schemaVersion":1,"workspace":linked,"query":"held","match":"name"}
            })
        )
    )
    .unwrap();
    let waiter = gate.clone();
    tokio::task::spawn_blocking(move || waiter.await_held(1))
        .await
        .unwrap();
    // Admission was observed before the test clock advances. One retryable
    // read now returns to the worker loop, where the virtual deadline wins.
    runtime.advance_mcp_clock_for_tests(trellis::mcp::CALL_DEADLINE + Duration::from_secs(1));
    gate.open();
    let reply = next_reply(&mut reader);
    tool(&reply, Some("deadline_exceeded"), true);
    let envelope = &reply["result"]["structuredContent"];
    assert_eq!(envelope["workspace"], json!(linked), "{reply}");
    assert!(envelope["catchingUp"].is_boolean(), "{reply}");
    assert!(
        envelope["error"].get("attemptedWorkspace").is_none(),
        "{reply}"
    );
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
}

#[test]
fn mcp_declaration_body_edit_retains_id_but_changes_selected_hash_and_pin() {
    use trellis::store::Store;
    let temp = tempfile::tempdir().unwrap();
    let root = checkout(temp.path());
    let path = root.join("a.js");
    fs::write(&path, "function Alpha(first, second) { return first; }\n").unwrap();
    let store = trellis::testing::retry_admission(|| Store::open_for_tests(temp.path(), &root));
    store.mcp_prepare_virgin_queue_for_tests().unwrap();
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let writer = store.publication_for_tests().unwrap();
    let publish = |expected| {
        let (graph, native, capture) = trellis::indexer::index_workspace_bundle(
            &trellis::indexer::IndexOptions::new(root.clone()),
            store.root_id(),
            &cancel,
            |_| {},
        )
        .unwrap();
        store
            .publish_native(&graph, &capture, &native, &writer, expected, &cancel)
            .unwrap()
    };
    let first = publish(store.index_baseline().unwrap());
    let selected = store.evidence_response().unwrap();
    let found = selected.mcp_find_in("Alpha", 20, None, None).unwrap();
    let symbol_id = found.symbols[0].declaration.syntax_id.clone();
    let original = selected.mcp_declaration(&symbol_id, None).unwrap().unwrap();
    assert_eq!(original.declaration.header.parameters.len(), 2);
    assert_eq!(
        original.declaration.header.parameters[0].name.as_deref(),
        Some("first")
    );
    assert_eq!(
        original.declaration.header.parameters[1].name.as_deref(),
        Some("second")
    );
    assert_eq!(
        *original.provenance[0].id,
        *original.declaration.provenance_id
    );
    assert_eq!(original.provenance[0].content_hash, original.content_hash);
    assert_eq!(original.coverage[0].document_path, "a.js");
    let module = selected
        .mcp_find_in("sid:v1:", 50, None, None)
        .unwrap()
        .symbols
        .into_iter()
        .find(|s| s.declaration.name.is_none())
        .unwrap();
    assert!(
        selected
            .mcp_declaration(&module.declaration.syntax_id, None)
            .unwrap()
            .unwrap()
            .declaration
            .name
            .is_none()
    );
    drop(selected);
    fs::write(&path, "function Alpha(first, second) { return second; }\n").unwrap();
    let second = publish(first);
    assert_ne!(first, second);
    let selected = store.evidence_response().unwrap();
    let stale = selected
        .mcp_declaration(&format!("sid:v1:{}", "0".repeat(32)), Some(first))
        .err()
        .unwrap();
    assert!(
        stale.to_string().starts_with("revision conflict:"),
        "{stale:#}"
    );
    let changed = selected.mcp_declaration(&symbol_id, None).unwrap().unwrap();
    assert_eq!(changed.declaration.syntax_id, symbol_id);
    assert_ne!(changed.content_hash, original.content_hash);
    assert_ne!(
        changed.provenance[0].revision_id,
        original.provenance[0].revision_id
    );
    assert_eq!(changed.provenance[0].content_hash, changed.content_hash);
    assert!(
        selected
            .mcp_declaration(&format!("sid:v1:{}", "0".repeat(32)), None)
            .unwrap()
            .is_none()
    );
}

#[test]
fn mcp_declaration_corrupt_required_proof_refuses_whole_result() {
    use trellis::store::Store;
    // A missing header is corruption; a well-formed but wrong content hash
    // is trusted on read (#261).
    {
        let fault = "missing_header";
        let temp = tempfile::tempdir().unwrap();
        let root = checkout(temp.path());
        fs::write(root.join("a.js"), "function Alpha() {}\n").unwrap();
        let store = trellis::testing::retry_admission(|| Store::open_for_tests(temp.path(), &root));
        store.mcp_prepare_virgin_queue_for_tests().unwrap();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (graph, native, capture) = trellis::indexer::index_workspace_bundle(
            &trellis::indexer::IndexOptions::new(root.clone()),
            store.root_id(),
            &cancel,
            |_| {},
        )
        .unwrap();
        let writer = store.publication_for_tests().unwrap();
        store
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
        let response = store.evidence_response().unwrap();
        let id = response
            .mcp_find_in("Alpha", 20, None, None)
            .unwrap()
            .symbols[0]
            .declaration
            .syntax_id
            .clone();
        assert!(response.mcp_declaration(&id, None).unwrap().is_some());
        response.finish(()).unwrap();
        drop(response);
        let writer = store.publication_for_tests().unwrap();
        store.mcp_corrupt_find_for_tests(&writer, fault).unwrap();
        drop(writer);
        let response = store.evidence_response().unwrap();
        let error = response.mcp_declaration(&id, None).err().unwrap();
        assert!(
            !error.to_string().starts_with("revision conflict:"),
            "{fault}: {error:#}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_declaration_cold_head_precedes_complete_pin_conflict() {
    use trellis::daemon::registry::CheckoutRegistry;
    use trellis::store::topology::{TopologyRoots, WorkspaceIdentity};
    let temp = tempfile::tempdir().unwrap();
    let root = checkout(temp.path());
    let identity = WorkspaceIdentity::discover(Some(&root), &root)
        .unwrap()
        .attach_marker()
        .unwrap();
    let topology =
        TopologyRoots::isolated_for_tests(temp.path().join("cache"), temp.path().join("data"));
    let mut registry = CheckoutRegistry::with_roots(topology);
    registry.attach_launch(143, &identity).unwrap();
    // The call starts the first index; held until the answer is in.
    let (release, held) = mpsc::channel::<()>();
    let held = std::sync::Mutex::new(held);
    registry.set_next_startup_hook_for_tests(std::sync::Arc::new(move || {
        let _ = held
            .lock()
            .unwrap()
            .recv_timeout(trellis::testing::HANG_BACKSTOP);
    }));
    let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
    let (mut client, mut reader, session) = socket_session(&identity, &registry, 143, None);
    writeln!(client, "{}", modern(json!(1), "tools/call", json!({
        "name":"trellis_explore", "arguments":{"schemaVersion":1,
        "target":format!("sid:v1:{}", "0".repeat(32)),
        "expectedBasis":{"indexGeneration":"123e4567-e89b-42d3-a456-426614174000","indexRevision":1}}
    }))).unwrap();
    let response = next_reply(&mut reader);
    tool(&response, Some("index_not_ready"), true);
    drop(release);
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_outgoing_selected_direct_calls_and_unresolved_hints() {
    use trellis::daemon::registry::CheckoutRegistry;
    use trellis::store::{
        Store,
        topology::{TopologyRoots, WorkspaceIdentity},
    };
    let temp = tempfile::tempdir().unwrap();
    let root = checkout(temp.path());
    fs::write(
        root.join("a.js"),
        "function Alpha() { Beta(); }\nfunction Beta() {}\n",
    )
    .unwrap();
    let identity = WorkspaceIdentity::discover(Some(&root), &root)
        .unwrap()
        .attach_marker()
        .unwrap();
    let store = trellis::testing::retry_admission(|| Store::open_for_tests(temp.path(), &root));
    store.mcp_prepare_virgin_queue_for_tests().unwrap();
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (graph, native, capture) = trellis::indexer::index_workspace_bundle(
        &trellis::indexer::IndexOptions::new(root.clone()),
        store.root_id(),
        &cancel,
        |_| {},
    )
    .unwrap();
    let writer = store.publication_for_tests().unwrap();
    store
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
    drop(store);
    let topology =
        TopologyRoots::isolated_for_tests(temp.path().join("cache"), temp.path().join("data"));
    let mut registry = CheckoutRegistry::with_roots(topology);
    registry.attach_launch(300, &identity).unwrap();
    let (entered_tx, entered_rx) = mpsc::sync_channel(1);
    let (release_tx, release_rx) = mpsc::sync_channel(1);
    let release_rx = std::sync::Mutex::new(release_rx);
    registry.set_next_startup_hook_for_tests(std::sync::Arc::new(move || {
        entered_tx.send(()).unwrap();
        release_rx
            .lock()
            .unwrap()
            .recv_timeout(trellis::testing::HANG_BACKSTOP)
            .unwrap();
    }));
    registry.activate(&identity.root_key).unwrap();
    entered_rx
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .unwrap();
    let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
    architecture_built_while_held(&registry, &identity).await;
    let (mut client, mut reader, session) = socket_session(&identity, &registry, 300, None);
    let ask = |client: &mut std::os::unix::net::UnixStream,
               reader: &mut BufReader<std::os::unix::net::UnixStream>,
               id,
               name,
               args: Value| {
        writeln!(
            client,
            "{}",
            modern(
                json!(id),
                "tools/call",
                json!({"name":name,"arguments":args})
            )
        )
        .unwrap();
        next_reply(reader)
    };
    let found = ask(
        &mut client,
        &mut reader,
        1,
        "trellis_search",
        json!({"schemaVersion":1,"query":"Alpha","match":"name"}),
    );
    tool(&found, None, true);
    let symbol_id = &found["result"]["structuredContent"]["data"]["hits"][0]["target"];
    let response = ask(
        &mut client,
        &mut reader,
        2,
        "trellis_explore",
        json!({"schemaVersion":1,"target":symbol_id,"aspects":["callees"],"detail":"full"}),
    );
    tool(&response, None, true);
    assert_eq!(response["result"]["structuredContent"]["catchingUp"], true);
    let calls = explore_rows(&response, "outgoing_call");
    assert_eq!(calls.len(), 1);
    let call = calls[0];
    assert_eq!(call["calleeText"], "Beta");
    assert_eq!(call["disposition"], "unresolved");
    assert!(call["binding"].is_null());
    // The call's lines are the source lines that hold its byte range.
    let selected_source = ask(
        &mut client,
        &mut reader,
        4,
        "trellis_explore",
        json!({"schemaVersion":1,"target":"a.js","kind":"file","aspects":["source"],"detail":"full",
            "expectedBasis":response["result"]["structuredContent"]["basis"]}),
    );
    tool(&selected_source, None, true);
    let line = explore_rows(&selected_source, "source_line")
        .into_iter()
        .find(|line| line["startLine"] == call["lines"]["start"])
        .expect("the call's line");
    assert_eq!(call["lines"]["start"], call["lines"]["end"]);
    assert!(line["byteRange"]["start"].as_u64() <= call["range"]["start"].as_u64());
    assert!(line["byteRange"]["end"].as_u64() >= call["range"]["end"].as_u64());
    let mut stale = found["result"]["structuredContent"]["evidenceBasis"].clone();
    stale["indexRevision"] = json!(stale["indexRevision"].as_u64().unwrap() + 1);
    let refused = ask(
        &mut client,
        &mut reader,
        3,
        "trellis_explore",
        json!({"schemaVersion":1,"target":format!("sid:v1:{}","0".repeat(32)),"aspects":["callees"],"expectedBasis":stale}),
    );
    tool(&refused, Some("revision_conflict"), true);
    assert_eq!(
        refused["result"]["structuredContent"]["error"]["currentBasis"],
        found["result"]["structuredContent"]["evidenceBasis"]
    );
    release_tx.send(()).unwrap();
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
}

/// The reply of Explore's callees of `owner`, by its search target.
async fn explored_callees(files: &[(&str, &str)], owner: &str) -> Value {
    let checkout = crate::explore_catalog::Checkout::with_files(files).await;
    let mut session = checkout.session();
    let found = session.ask(
        "trellis_search",
        json!({"schemaVersion":1,"query":owner,"match":"name"}),
    );
    let hits = found["data"]["hits"].as_array().unwrap();
    let hit = hits
        .iter()
        .find(|hit| spelled_hit(hit)["name"] == owner)
        .unwrap();
    session.request(
        "tools/call",
        json!({"name":"trellis_explore","arguments":{"schemaVersion":1,"target":hit["target"],
            "aspects":["callees"],"detail":"full"}}),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_corrupt_reads_omit_current_basis_but_stale_pin_conflicts() {
    use trellis::daemon::registry::CheckoutRegistry;
    use trellis::store::{
        Store,
        topology::{TopologyRoots, WorkspaceIdentity},
    };
    let temp = tempfile::tempdir().unwrap();
    let root = checkout(temp.path());
    fs::write(root.join("a.js"), "function Alpha() { Alpha(); }\n").unwrap();
    let store = trellis::testing::retry_admission(|| Store::open_for_tests(temp.path(), &root));
    store.mcp_prepare_virgin_queue_for_tests().unwrap();
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (graph, native, capture) = trellis::indexer::index_workspace_bundle(
        &trellis::indexer::IndexOptions::new(root.clone()),
        store.root_id(),
        &cancel,
        |_| {},
    )
    .unwrap();
    let writer = store.publication_for_tests().unwrap();
    store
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
    let selected = store.evidence_response().unwrap();
    let id = selected
        .mcp_find_in("Alpha", 20, None, None)
        .unwrap()
        .symbols[0]
        .declaration
        .syntax_id
        .clone();
    selected.finish(()).unwrap();
    drop(selected);
    drop(store);
    let identity = WorkspaceIdentity::discover(Some(&root), &root)
        .unwrap()
        .attach_marker()
        .unwrap();
    let topology =
        TopologyRoots::isolated_for_tests(temp.path().join("cache"), temp.path().join("data"));
    let mut registry = CheckoutRegistry::with_roots(topology);
    registry.attach_launch(371, &identity).unwrap();
    let runtime = registry.activate(&identity.root_key).unwrap();
    tokio::time::timeout(trellis::testing::HANG_BACKSTOP, async {
        loop {
            if let Ok((response, catching_up)) = runtime.evidence_response()
                && response.finish(()).is_ok()
                && !catching_up
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("runtime did not complete startup");
    let scheduler = runtime.browser_scheduler().unwrap();
    let _worker = scheduler.hold_worker_for_tests();
    let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
    for corrupt in [false, true] {
        if corrupt {
            let store =
                trellis::testing::retry_admission(|| Store::open_for_tests(temp.path(), &root));
            let writer = store.publication_for_tests().unwrap();
            store
                .mcp_corrupt_find_for_tests(&writer, "missing_header")
                .unwrap();
            drop(writer);
            drop(store);
        }
        for legacy in [false, true] {
            let (mut client, mut reader, session) = socket_session(&identity, &registry, 371, None);
            if legacy {
                writeln!(
                    client,
                    "{}",
                    request(
                        json!(0),
                        "initialize",
                        fixture()["legacyInitialize"].clone()
                    )
                )
                .unwrap();
                assert_eq!(
                    next_reply(&mut reader)["result"]["protocolVersion"],
                    "2025-11-25"
                );
                writeln!(
                    client,
                    "{}",
                    json!({"jsonrpc":"2.0","method":"notifications/initialized"})
                )
                .unwrap();
            }
            for (name, base) in [
                (
                    "trellis_search",
                    json!({"schemaVersion":1,"query":"Alpha","match":"name"}),
                ),
                (
                    "trellis_explore",
                    json!({"schemaVersion":1,"target":id,"aspects":["declaration"]}),
                ),
                (
                    "trellis_explore",
                    json!({"schemaVersion":1,"target":id,"aspects":["callees"]}),
                ),
            ] {
                let mut args = base;
                if !corrupt {
                    args["expectedBasis"] = json!({"indexGeneration":"123e4567-e89b-12d3-a456-426614174000","indexRevision":1});
                }
                writeln!(client, "{}", call(legacy, json!(1), name, args)).unwrap();
                let reply = next_reply(&mut reader);
                tool(
                    &reply,
                    Some(if corrupt {
                        "store_unavailable"
                    } else {
                        "revision_conflict"
                    }),
                    !legacy,
                );
                let envelope = &reply["result"]["structuredContent"];
                if corrupt {
                    assert!(
                        envelope["error"]["currentBasis"].is_null(),
                        "{legacy} {name}: {reply}"
                    );
                    assert!(envelope.get("data").is_none(), "{reply}");
                } else {
                    assert!(
                        envelope["error"]["currentBasis"].is_object(),
                        "{legacy} {name}: {reply}"
                    );
                }
            }
            drop(reader);
            drop(client);
            session.join().unwrap().unwrap();
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_wire_valid_basis_and_uint_are_not_silently_dropped() {
    use trellis::daemon::registry::CheckoutRegistry;
    use trellis::store::{
        Store,
        topology::{TopologyRoots, WorkspaceIdentity},
    };
    let temp = tempfile::tempdir().unwrap();
    let root = checkout(temp.path());
    fs::write(root.join("a.js"),
        "function Target0() {}\nfunction Target1() {}\nfunction Target2() {}\nfunction Owner() { Target0(); Target1(); Target2(); }\n").unwrap();
    let identity = WorkspaceIdentity::discover(Some(&root), &root)
        .unwrap()
        .attach_marker()
        .unwrap();
    let store = trellis::testing::retry_admission(|| Store::open_for_tests(temp.path(), &root));
    store.mcp_prepare_virgin_queue_for_tests().unwrap();
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (graph, native, capture) = trellis::indexer::index_workspace_bundle(
        &trellis::indexer::IndexOptions::new(root.clone()),
        store.root_id(),
        &cancel,
        |_| {},
    )
    .unwrap();
    let writer = store.publication_for_tests().unwrap();
    store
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
    drop(store);
    let topology =
        TopologyRoots::isolated_for_tests(temp.path().join("cache"), temp.path().join("data"));
    let mut registry = CheckoutRegistry::with_roots(topology);
    registry.attach_launch(370, &identity).unwrap();
    let runtime = registry.activate(&identity.root_key).unwrap();
    tokio::time::timeout(trellis::testing::HANG_BACKSTOP, async {
        loop {
            if let Ok((response, catching_up)) = runtime.evidence_response()
                && response.finish(()).is_ok()
                && !catching_up
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("runtime did not complete startup");
    let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
    architecture_built(&registry, &identity).await;
    for legacy in [false, true] {
        let (mut client, mut reader, session) = socket_session(&identity, &registry, 370, None);
        if legacy {
            writeln!(
                client,
                "{}",
                request(
                    json!(0),
                    "initialize",
                    fixture()["legacyInitialize"].clone()
                )
            )
            .unwrap();
            assert_eq!(
                next_reply(&mut reader)["result"]["protocolVersion"],
                "2025-11-25"
            );
            writeln!(
                client,
                "{}",
                json!({"jsonrpc":"2.0","method":"notifications/initialized"})
            )
            .unwrap();
        }
        let mut ask = |name: &str, args: Value| -> Value {
            writeln!(client, "{}", call(legacy, json!(1), name, args)).unwrap();
            let reply = next_reply(&mut reader);
            assert_eq!(reply["id"], 1, "{reply}");
            reply["result"]["structuredContent"].clone()
        };
        let found = ask(
            "trellis_search",
            json!({"schemaVersion":1,"query":"Owner","match":"name"}),
        );
        let pin = found["evidenceBasis"].clone();
        let id = found["data"]["hits"][0]["target"].clone();
        let requests = [
            (
                "trellis_search",
                json!({"schemaVersion":1,"query":"Target","match":"name"}),
            ),
            (
                "trellis_show",
                json!({"schemaVersion":1,"target":"a.js","kind":"file","line":1}),
            ),
            (
                "trellis_explore",
                json!({"schemaVersion":1,"target":id,"aspects":["callees"]}),
            ),
            (
                "trellis_explore",
                json!({"schemaVersion":1,"target":"a.js","kind":"file","aspects":["source"]}),
            ),
        ];
        for (name, base) in requests {
            for stale in [
                json!({"indexGeneration":"123e4567-e89b-12d3-a456-426614174000","indexRevision":1}),
                serde_json::from_str::<Value>(&format!(
                    r#"{{"indexGeneration":"{}","indexRevision":{}.0}}"#,
                    pin["indexGeneration"].as_str().unwrap(),
                    pin["indexRevision"].as_u64().unwrap() + 1
                ))
                .unwrap(),
            ] {
                let mut args = base.clone();
                args["expectedBasis"] = stale.clone();
                let envelope = ask(name, args);
                // Show answers a passed pin as an outcome, not as an error.
                if name == "trellis_show" {
                    assert_eq!(
                        envelope["data"]["outcome"], "stale",
                        "{legacy} {name} stale={stale}: {envelope}"
                    );
                    continue;
                }
                assert_eq!(
                    envelope["error"]["code"], "revision_conflict",
                    "{legacy} {name} stale={stale}: {envelope}"
                );
                assert_eq!(envelope["error"]["currentBasis"], pin);
            }
            let mut args = base;
            args["expectedBasis"] = serde_json::from_str(&format!(
                r#"{{"indexGeneration":"{}","indexRevision":{}e0}}"#,
                pin["indexGeneration"].as_str().unwrap(),
                pin["indexRevision"].as_u64().unwrap()
            ))
            .unwrap();
            let envelope = ask(name, args);
            assert!(
                envelope.get("data").is_some() && envelope["data"]["outcome"] != "stale",
                "{legacy} {name}: {envelope}"
            );
        }
        let found = ask(
            "trellis_search",
            serde_json::from_str(
                r#"{"schemaVersion":1,"query":"Target","match":"name","limit":1.0}"#,
            )
            .unwrap(),
        );
        assert_eq!(
            found["data"]["hits"].as_array().map(Vec::len),
            Some(1),
            "{legacy}: {found}"
        );
        let callees = ask(
            "trellis_explore",
            serde_json::from_str(&format!(
                r#"{{"schemaVersion":1,"target":{id},"aspects":["callees"],"limit":2e0}}"#
            ))
            .unwrap(),
        );
        assert_eq!(
            callees["data"]["sections"][0]["rows"]
                .as_array()
                .map(Vec::len),
            Some(2),
            "{legacy}: {callees}"
        );
        let shown = ask(
            "trellis_show",
            serde_json::from_str(
                r#"{"schemaVersion":1,"target":"a.js","kind":"file","line":10e-1}"#,
            )
            .unwrap(),
        );
        assert_eq!(shown["data"]["outcome"], "no_viewer", "{legacy}: {shown}");
        drop(reader);
        drop(client);
        session.join().unwrap().unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_outgoing_measured_escaped_identifier_matches_decoded_declaration() {
    let reply = explored_callees(
        &[(
            "a.js",
            "function Target() {}\nfunction Owner() { obj.\\u{54}arget(); }\n",
        )],
        "Owner",
    )
    .await;
    tool(&reply, None, true);
    let call = explore_rows(&reply, "outgoing_call")[0];
    assert_eq!(call["calleeText"], "\\u{54}arget");
    assert_eq!(
        call["nativeCandidates"]["items"].as_array().unwrap().len(),
        1,
        "{reply}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_outgoing_nested_owner_and_compound_member_exclusion() {
    let reply = explored_callees(
        &[(
            "a.js",
            "function Target() {}\nfunction Outer() { Target(); function Inner() { Target(); } obj.Target(); }\n",
        )],
        "Outer").await;
    tool(&reply, None, true);
    let calls = explore_rows(&reply, "outgoing_call");
    assert_eq!(
        calls.len(),
        2,
        "nested Inner call must not become Outer call: {reply}"
    );
    assert_eq!(calls[0]["calleeText"], "Target");
    assert_eq!(calls[1]["calleeText"], "Target");
    assert_eq!(
        calls[0]["nativeCandidates"]["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        calls[1]["nativeCandidates"]["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    for call in &calls {
        assert_eq!(call["disposition"], "unresolved");
        assert!(call["targetId"].is_null());
        assert!(call["binding"].is_null());
    }
    assert!(
        calls[0]["range"]["start"].as_u64().unwrap() < calls[1]["range"]["start"].as_u64().unwrap()
    );
    let inner = explored_callees(
        &[(
            "a.js",
            "function Target() {}\nfunction Outer() { function Inner() { Target(); } }\n",
        )],
        "Inner",
    )
    .await;
    tool(&inner, None, true);
    assert_eq!(explore_rows(&inner, "outgoing_call").len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_outgoing_nine_hints_exact_omissions_and_language_scope() {
    let mut files: Vec<(String, String)> = (0..9)
        .map(|i| (format!("b{i}.js"), "function Target() {}\n".to_owned()))
        .collect();
    files.push(("a.js".into(), "function Owner() { Target(); }\n".into()));
    files.push(("c.py".into(), "def Target():\n    pass\n".into()));
    let borrowed: Vec<_> = files
        .iter()
        .map(|(p, s)| (p.as_str(), s.as_str()))
        .collect();
    let reply = explored_callees(&borrowed, "Owner").await;
    tool(&reply, None, true);
    let envelope = &reply["result"]["structuredContent"];
    let data = &envelope["data"]["sections"][0]["meta"]["native"];
    let call = explore_rows(&reply, "outgoing_call")[0];
    let hints = call["nativeCandidates"]["items"].as_array().unwrap();
    assert_eq!(hints.len(), 8, "{reply}");
    assert_eq!(call["nativeCandidates"]["omitted"], 1);
    assert_eq!(call["nativeCandidates"]["complete"], false);
    // The eight-hint cap is reported per call, never as a cut section (#167).
    assert_eq!(envelope["truncated"], false);
    assert_eq!(data["coverage"].as_array().unwrap().len(), 9);
    assert_eq!(data["provenance"].as_array().unwrap().len(), 9);
    assert_eq!(
        emitted_document(data, &hints[0])["document"]["path"],
        "b0.js"
    );
    assert_eq!(
        emitted_document(data, &hints[7])["document"]["path"],
        "b7.js"
    );
    assert!(hints.iter().all(
        |candidate| emitted_document(data, candidate)["document"]["language"] == "javascript"
    ));
    let documents = data["documents"].as_array().unwrap();
    assert_eq!(documents.len(), 9); // One owner version and eight emitted hint versions.
    for candidate in hints {
        assert!(candidate.get("lines").is_none());
        let entry = emitted_document(data, candidate);
        assert!(data["provenance"].as_array().unwrap().iter().any(|proof| {
            proof["id"] == entry["provenanceId"]
                && proof["document"] == entry["document"]
                && proof["revisionId"] == entry["revisionId"]
        }));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_outgoing_compound_expression_has_no_guessed_hint() {
    let reply = explored_callees(
        &[(
            "a.js",
            "function Target() {}\nfunction Owner() { (obj.Target)(); Target(); }\n",
        )],
        "Owner",
    )
    .await;
    tool(&reply, None, true);
    let calls = explore_rows(&reply, "outgoing_call");
    assert_eq!(calls.len(), 2);
    assert!(
        calls[0]["calleeRange"].is_null(),
        "compound callee cannot be a token: {reply}"
    );
    assert!(calls[0]["calleeText"].is_null());
    assert_eq!(calls[0]["nativeCandidates"]["items"], json!([]));
    assert_eq!(calls[0]["nativeCandidates"]["omitted"], 0);
    assert_eq!(
        calls[1]["nativeCandidates"]["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

/// Mutate an already published derived fixture only while no Store/SQLite handle is live.
/// The next selected response must either omit an unverified optional hint or fail
/// the whole required answer, never quietly claim a complete proof.
async fn mcp_outgoing_corrupt_boundary_fixture(fault: &str) -> Value {
    use trellis::daemon::registry::CheckoutRegistry;
    use trellis::store::{
        Store,
        topology::{TopologyRoots, WorkspaceIdentity},
    };
    let temp = tempfile::tempdir().unwrap();
    let root = checkout(temp.path());
    fs::write(root.join("owner.js"), "function Owner() { Target(); }\n").unwrap();
    fs::write(root.join("target.js"), "function Target() {}\n").unwrap();
    let identity = WorkspaceIdentity::discover(Some(&root), &root)
        .unwrap()
        .attach_marker()
        .unwrap();
    let store = trellis::testing::retry_admission(|| Store::open_for_tests(temp.path(), &root));
    store.mcp_prepare_virgin_queue_for_tests().unwrap();
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (graph, native, capture) = trellis::indexer::index_workspace_bundle(
        &trellis::indexer::IndexOptions::new(root.clone()),
        store.root_id(),
        &cancel,
        |_| {},
    )
    .unwrap();
    let writer = store.publication_for_tests().unwrap();
    store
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
    let selected = store.evidence_response().unwrap();
    let owner_id = selected
        .mcp_find_in("Owner", 20, None, None)
        .unwrap()
        .symbols
        .into_iter()
        .find(|s| s.declaration.name.as_deref() == Some("Owner"))
        .unwrap()
        .declaration
        .syntax_id;
    selected.finish(()).unwrap();
    drop(selected);
    drop(store);
    let topology =
        TopologyRoots::isolated_for_tests(temp.path().join("cache"), temp.path().join("data"));
    let db_path = topology.index_db(&identity);
    // The subject is this one read's handling of the corrupt rows. The owner's build reads the
    // same rows, and would report them and latch the head for a rebuild (#878), so it has
    // finished before they are damaged.
    let mut registry = CheckoutRegistry::with_roots(topology);
    registry.attach_launch(302, &identity).unwrap();
    registry.activate(&identity.root_key).unwrap();
    let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
    architecture_built(&registry, &identity).await;
    {
        let db = rusqlite::Connection::open(&db_path).unwrap();
        db.pragma_update(None, "foreign_keys", "OFF").unwrap();
        // The ID rewrite also leaves a keyed header orphan. This tests
        // optional closure rejection, not an isolated canonical-ID branch.
        // Native provenance IDs are derived from the selected V8 scope; there
        // is no independent stored optional proof ID to corrupt here.
        let (sql, expect) = match fault {
            "orphaned_optional_id" => (
                // Keep the BLOB decodable for the optional ranking query; the
                // stale keyed header then makes the candidate fail verification.
                "UPDATE native_version_declarations SET syntax_id=X'00000000000000000000000000000000' WHERE name='Target'",
                1,
            ),
            "missing_optional_header" => (
                "DELETE FROM native_version_headers WHERE syntax_id IN (SELECT syntax_id FROM native_version_declarations WHERE name='Target')",
                1,
            ),
            "invalid_optional_coverage" => (
                "UPDATE revision_documents SET coverage_selected=0,coverage_state='omitted',coverage_diagnostic='fixture unselected' WHERE path='target.js'",
                1,
            ),
            "missing_required_owner_header" => (
                "DELETE FROM native_version_headers WHERE syntax_id IN (SELECT syntax_id FROM native_version_declarations WHERE name='Owner')",
                1,
            ),
            "missing_required_owner_coverage" => (
                "UPDATE revision_documents SET coverage_selected=0,coverage_state='omitted',coverage_diagnostic='fixture unselected' WHERE path='owner.js'",
                1,
            ),
            "invalid_required_call_id" => (
                "UPDATE native_version_calls SET id=X'00' WHERE owner_syntax_id IN (SELECT syntax_id FROM native_version_declarations WHERE name='Owner')",
                1,
            ),
            _ => panic!("unknown fixture fault: {fault}"),
        };
        assert_eq!(db.execute(sql, []).unwrap(), expect, "{fault}");
    }
    let (mut client, mut reader, session) = socket_session(&identity, &registry, 302, None);
    writeln!(
        client,
        "{}",
        call(
            false,
            json!(2),
            "trellis_explore",
            json!({
                "schemaVersion":1,"target":owner_id,"aspects":["callees"],"detail":"full"
            })
        )
    )
    .unwrap();
    let reply = next_reply(&mut reader);
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
    reply
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_outgoing_unverified_optional_candidate_never_poison_required_answer() {
    for fault in [
        "orphaned_optional_id",
        "missing_optional_header",
        "invalid_optional_coverage",
    ] {
        let reply = mcp_outgoing_corrupt_boundary_fixture(fault).await;
        assert!(
            reply["result"]["structuredContent"]["error"].is_null(),
            "{fault}: {reply}"
        );
        tool(&reply, None, true);
        let calls = explore_rows(&reply, "outgoing_call");
        assert_eq!(calls.len(), 1, "required call lost under {fault}: {reply}");
        assert_eq!(calls[0]["calleeText"], "Target");
        assert_eq!(calls[0]["disposition"], "unresolved");
        assert_eq!(
            calls[0]["nativeCandidates"]["items"],
            json!([]),
            "{fault}: {reply}"
        );
        assert_eq!(
            calls[0]["nativeCandidates"]["omitted"], 0,
            "{fault}: {reply}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_outgoing_corrupt_required_owner_or_call_refuses_whole_result() {
    for fault in [
        "missing_required_owner_header",
        "missing_required_owner_coverage",
        "invalid_required_call_id",
    ] {
        let reply = mcp_outgoing_corrupt_boundary_fixture(fault).await;
        tool(&reply, Some("store_unavailable"), true);
        let envelope = &reply["result"]["structuredContent"];
        assert!(
            envelope.get("data").is_none(),
            "corrupt required evidence yielded partial data: {fault}: {reply}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_outgoing_prior_revision_target_is_not_a_selected_candidate() {
    use trellis::daemon::registry::CheckoutRegistry;
    use trellis::store::{
        Store,
        topology::{TopologyRoots, WorkspaceIdentity},
    };
    let temp = tempfile::tempdir().unwrap();
    let root = checkout(temp.path());
    fs::write(root.join("owner.js"), "function Owner() { Target(); }\n").unwrap();
    let target = root.join("target.js");
    fs::write(&target, "function Target() {}\n").unwrap();
    let identity = WorkspaceIdentity::discover(Some(&root), &root)
        .unwrap()
        .attach_marker()
        .unwrap();
    let store = trellis::testing::retry_admission(|| Store::open_for_tests(temp.path(), &root));
    store.mcp_prepare_virgin_queue_for_tests().unwrap();
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let writer = store.publication_for_tests().unwrap();
    let publish = |baseline| {
        let (graph, native, capture) = trellis::indexer::index_workspace_bundle(
            &trellis::indexer::IndexOptions::new(root.clone()),
            store.root_id(),
            &cancel,
            |_| {},
        )
        .unwrap();
        store
            .publish_native(&graph, &capture, &native, &writer, baseline, &cancel)
            .unwrap()
    };
    let first = publish(store.index_baseline().unwrap());
    let selected = store.evidence_response().unwrap();
    let owner_id = selected
        .mcp_find_in("Owner", 20, None, None)
        .unwrap()
        .symbols
        .into_iter()
        .find(|s| s.declaration.name.as_deref() == Some("Owner"))
        .unwrap()
        .declaration
        .syntax_id;
    let first_calls = selected
        .mcp_native_outgoing(
            &owner_id,
            None,
            None,
            &|| std::time::Instant::now(),
            std::time::Instant::now() + trellis::testing::HANG_BACKSTOP,
            &mut || Ok(()),
        )
        .unwrap()
        .unwrap();
    assert_eq!(first_calls.calls.len(), 1);
    assert_eq!(first_calls.calls[0].selected.candidates.len(), 1);
    selected.finish(()).unwrap();
    drop(selected);
    fs::write(&target, "function Other() {}\n").unwrap();
    let second = publish(first);
    assert_ne!(first, second);
    drop(writer);
    drop(store);
    let topology =
        TopologyRoots::isolated_for_tests(temp.path().join("cache"), temp.path().join("data"));
    let db = rusqlite::Connection::open(topology.index_db(&identity)).unwrap();
    let prior: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM native_version_declarations WHERE name='Target'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(prior > 0, "fixture must retain prior Target records");
    drop(db);
    let mut registry = CheckoutRegistry::with_roots(topology);
    registry.attach_launch(303, &identity).unwrap();
    registry.activate(&identity.root_key).unwrap();
    let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
    architecture_built(&registry, &identity).await;
    let (mut client, mut reader, session) = socket_session(&identity, &registry, 303, None);
    writeln!(
        client,
        "{}",
        call(
            false,
            json!(2),
            "trellis_explore",
            json!({
                "schemaVersion":1,"target":owner_id,"aspects":["callees"],"detail":"full"
            })
        )
    )
    .unwrap();
    let reply = next_reply(&mut reader);
    tool(&reply, None, true);
    let calls = explore_rows(&reply, "outgoing_call");
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0]["nativeCandidates"]["items"],
        json!([]),
        "prior target leaked into selected revision: {reply}"
    );
    assert_eq!(calls[0]["nativeCandidates"]["omitted"], 0);
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_source_selected_cached_bytes_not_disk() {
    use trellis::daemon::registry::CheckoutRegistry;
    use trellis::store::{
        Store,
        topology::{TopologyRoots, WorkspaceIdentity},
    };
    let temp = tempfile::tempdir().unwrap();
    let root = checkout(temp.path());
    fs::write(root.join("a.js"), "a\r\nb\n").unwrap();
    let identity = WorkspaceIdentity::discover(Some(&root), &root)
        .unwrap()
        .attach_marker()
        .unwrap();
    let store = trellis::testing::retry_admission(|| Store::open_for_tests(temp.path(), &root));
    store.mcp_prepare_virgin_queue_for_tests().unwrap();
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (graph, native, capture) = trellis::indexer::index_workspace_bundle(
        &trellis::indexer::IndexOptions::new(root.clone()),
        store.root_id(),
        &cancel,
        |_| {},
    )
    .unwrap();
    let writer = store.publication_for_tests().unwrap();
    store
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
    drop(store);
    let topology =
        TopologyRoots::isolated_for_tests(temp.path().join("cache"), temp.path().join("data"));
    let mut registry = CheckoutRegistry::with_roots(topology);
    registry.attach_launch(143, &identity).unwrap();
    registry.activate(&identity.root_key).unwrap();
    let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
    let (mut client, mut reader, session) = socket_session(&identity, &registry, 143, None);
    writeln!(
        client,
        "{}",
        call(
            false,
            json!(1),
            "trellis_explore",
            json!({"schemaVersion":1,"target":"a.js","kind":"file","aspects":["source"],"detail":"full"})
        )
    )
    .unwrap();
    let response = next_reply(&mut reader);
    tool(&response, None, true);
    let data = explore_rows(&response, "source_line")[0];
    assert_eq!(data["text"], "a\r\n");
    assert_eq!(data["byteRange"], json!({"start":0,"end":3}));
    assert_eq!(data["path"], "a.js");
    assert_eq!(data["startLine"], 1);
    assert_eq!(data["endLine"], 1);
    assert_eq!(
        data["evidence"],
        json!({"evidenceTier":"syntax",
        "semanticBasis":null,"freshness":"fresh","staleBecause":[]})
    );
    assert_eq!(response["result"]["structuredContent"]["partial"], false);
    assert_eq!(response["result"]["structuredContent"]["truncated"], false);
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_source_post_validation_invalid_bytes_only_selected_range_fails() {
    use sha2::{Digest, Sha256};
    use trellis::daemon::registry::CheckoutRegistry;
    use trellis::store::{
        Store,
        topology::{TopologyRoots, WorkspaceIdentity},
    };
    let temp = tempfile::tempdir().unwrap();
    let root = checkout(temp.path());
    fs::write(root.join("a.js"), "a\nb\n").unwrap();
    let store = trellis::testing::retry_admission(|| Store::open_for_tests(temp.path(), &root));
    store.mcp_prepare_virgin_queue_for_tests().unwrap();
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (graph, native, capture) = trellis::indexer::index_workspace_bundle(
        &trellis::indexer::IndexOptions::new(root.clone()),
        store.root_id(),
        &cancel,
        |_| {},
    )
    .unwrap();
    let writer = store.publication_for_tests().unwrap();
    store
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
    let identity = WorkspaceIdentity::discover(Some(&root), &root)
        .unwrap()
        .attach_marker()
        .unwrap();
    let topology =
        TopologyRoots::isolated_for_tests(temp.path().join("cache"), temp.path().join("data"));
    let mut registry = CheckoutRegistry::with_roots(topology);
    registry.attach_launch(144, &identity).unwrap();
    let runtime = registry.activate(&identity.root_key).unwrap();
    tokio::time::timeout(trellis::testing::HANG_BACKSTOP, async {
        loop {
            if let Ok((response, catching_up)) = runtime.evidence_response()
                && response.finish(()).is_ok()
                && !catching_up
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("runtime did not finish valid startup before source mutation");
    // The head's eager Architecture build (#798) reads every document: it has finished before
    // the bytes are damaged, so only the reads below see them.
    runtime
        .settled_for_tests(None)
        .await
        .unwrap_or_else(|error| panic!("{error}"));
    let writer = store.publication_for_tests().unwrap();
    let malformed = [0x61, 0x0a, 0xff, 0x0a];
    store
        .mcp_replace_validated_source_bytes_for_tests(&writer, "a.js", &malformed)
        .unwrap();
    drop(writer);
    let response = store.evidence_response().unwrap();
    let good = response
        .mcp_source("a.js", 1, 1, None, None)
        .unwrap()
        .unwrap();
    assert_eq!(good.text, "a\n");
    assert_eq!((good.byte_start, good.byte_end), (0, 2));
    assert_eq!(
        good.content_hash,
        "ead0215fe443756c2739e50b368ff79c283d540214d4ef503350fa25103198be"
    );
    assert_eq!(good.content_hash, hex::encode(Sha256::digest(malformed)));
    let wrong = response
        .mcp_source("a.js", 2, 2, None, Some(&"0".repeat(64)))
        .err()
        .unwrap();
    assert!(
        wrong.to_string().starts_with("revision conflict:"),
        "{wrong:#}"
    );
    let bad = response.mcp_source("a.js", 2, 2, None, None).err().unwrap();
    assert!(
        bad.to_string().starts_with("unsupported_encoding:"),
        "{bad:#}"
    );
    response.finish(()).unwrap();
    assert!(
        response.source_at("a.js", None).is_err(),
        "public attestation must not weaken"
    );
    drop(response);
    let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
    for legacy in [false, true] {
        let (mut client, mut reader, session) = socket_session(&identity, &registry, 144, None);
        if legacy {
            writeln!(
                client,
                "{}",
                request(
                    json!(90),
                    "initialize",
                    fixture()["legacyInitialize"].clone()
                )
            )
            .unwrap();
            assert_eq!(
                next_reply(&mut reader)["result"]["protocolVersion"],
                "2025-11-25"
            );
            writeln!(
                client,
                "{}",
                json!({"jsonrpc":"2.0","method":"notifications/initialized"})
            )
            .unwrap();
        }
        let read = |id, line: u64| {
            call(
                legacy,
                json!(id),
                "trellis_explore",
                json!({"schemaVersion":1,"target":"a.js","kind":"file","aspects":["source"],
                    "detail":"full","limit":1,"offset":line - 1}),
            )
        };
        // Explore reads the file whole to page its lines, so it refuses every page of it.
        writeln!(client, "{}", read(3, 1)).unwrap();
        let invalid = next_reply(&mut reader);
        tool(&invalid, Some("unsupported_encoding"), !legacy);
        let envelope = &invalid["result"]["structuredContent"];
        assert_eq!(envelope["error"]["retryable"], false);
        assert_eq!(
            envelope["error"]["currentBasis"],
            json!(store.index_baseline().unwrap())
        );
        assert_eq!(envelope["error"]["currentContentHash"], Value::Null);
        assert!(envelope.get("data").is_none(), "{invalid}");
        assert!(
            !invalid.to_string().contains('�'),
            "replacement character: {invalid}"
        );
        assert!(
            !invalid.to_string().contains("repair"),
            "repair text: {invalid}"
        );
        drop(reader);
        drop(client);
        session.join().unwrap().unwrap();
    }
}

#[test]
fn mcp_source_lf_ranges_exact_caps_and_hash_before_range() {
    use trellis::store::Store;
    let temp = tempfile::tempdir().unwrap();
    let root = checkout(temp.path());
    fs::write(root.join("a.js"), "a\r\nb\n").unwrap();
    let store = trellis::testing::retry_admission(|| Store::open_for_tests(temp.path(), &root));
    store.mcp_prepare_virgin_queue_for_tests().unwrap();
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (graph, native, capture) = trellis::indexer::index_workspace_bundle(
        &trellis::indexer::IndexOptions::new(root.clone()),
        store.root_id(),
        &cancel,
        |_| {},
    )
    .unwrap();
    let writer = store.publication_for_tests().unwrap();
    store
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
    fs::write(root.join("a.js"), "changed on disk\n").unwrap();
    let response = store.evidence_response().unwrap();
    let first = response
        .mcp_source("a.js", 1, 1, None, None)
        .unwrap()
        .unwrap();
    assert_eq!(first.text, "a\r\n");
    assert_eq!((first.byte_start, first.byte_end), (0, 3));
    let second = response
        .mcp_source("a.js", 2, 2, None, None)
        .unwrap()
        .unwrap();
    assert_eq!(second.text, "b\n");
    assert_eq!((second.byte_start, second.byte_end), (3, 5));
    for (start, end) in [(3, 3), (1, 3), (0, 1), (1, 201)] {
        assert!(response.mcp_source("a.js", start, end, None, None).is_err());
    }
    assert!(
        response
            .mcp_source("missing.js", 1, 1, None, None)
            .unwrap()
            .is_none()
    );
    let wrong = response
        .mcp_source("a.js", 3, 3, None, Some(&"0".repeat(64)))
        .err()
        .unwrap();
    assert!(
        wrong.to_string().starts_with("revision conflict:"),
        "{wrong:#}"
    );
    let wrong_pin = trellis::model::IndexPin {
        index_generation: first.pin.index_generation,
        index_revision: first.pin.index_revision + 1,
    };
    let pin_error = response
        .mcp_source("missing.js", 1, 1, Some(wrong_pin), None)
        .err()
        .unwrap();
    assert!(pin_error.to_string().starts_with("revision conflict:"));
    response.finish(()).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_source_required_selected_path_and_digest_refuse_corrupt_rows() {
    use trellis::daemon::registry::CheckoutRegistry;
    use trellis::store::{
        Store,
        topology::{TopologyRoots, WorkspaceIdentity},
    };
    for fault in ["missing_scope", "bad_digest", "bad_length"] {
        let temp = tempfile::tempdir().unwrap();
        let root = checkout(temp.path());
        fs::write(root.join("a.js"), "a\n").unwrap();
        let store = trellis::testing::retry_admission(|| Store::open_for_tests(temp.path(), &root));
        store.mcp_prepare_virgin_queue_for_tests().unwrap();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (graph, native, capture) = trellis::indexer::index_workspace_bundle(
            &trellis::indexer::IndexOptions::new(root.clone()),
            store.root_id(),
            &cancel,
            |_| {},
        )
        .unwrap();
        let writer = store.publication_for_tests().unwrap();
        store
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
        let before = store.evidence_response().unwrap();
        assert_eq!(
            before
                .mcp_source("a.js", 1, 1, None, None)
                .unwrap()
                .unwrap()
                .text,
            "a\n"
        );
        before.finish(()).unwrap();
        drop(before);
        let identity = WorkspaceIdentity::discover(Some(&root), &root)
            .unwrap()
            .attach_marker()
            .unwrap();
        let topology =
            TopologyRoots::isolated_for_tests(temp.path().join("cache"), temp.path().join("data"));
        let mut registry = CheckoutRegistry::with_roots(topology);
        registry.attach_launch(145, &identity).unwrap();
        let runtime = registry.activate(&identity.root_key).unwrap();
        tokio::time::timeout(trellis::testing::HANG_BACKSTOP, async {
            loop {
                if let Ok((response, catching_up)) = runtime.evidence_response()
                    && response.finish(()).is_ok()
                    && !catching_up
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("runtime did not finish valid startup before corruption");
        let scheduler = runtime.browser_scheduler().unwrap();
        let _worker = scheduler.hold_worker_for_tests();
        let writer = store.publication_for_tests().unwrap();
        store.mcp_corrupt_find_for_tests(&writer, fault).unwrap();
        drop(writer);
        let selected = store.evidence_response().unwrap();
        let error = selected.mcp_source("a.js", 1, 1, None, None).err().unwrap();
        let reason = format!("{error:#}");
        let expected = if fault == "missing_scope" {
            "store_unavailable: selected raw source identity mismatch"
        } else {
            "store_unavailable: selected raw source length or digest mismatch"
        };
        assert!(reason.contains(expected), "{fault}: {reason}");
        drop(selected);
        let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
        for legacy in [false, true] {
            let (mut client, mut reader, session) = socket_session(&identity, &registry, 145, None);
            if legacy {
                writeln!(
                    client,
                    "{}",
                    request(
                        json!(90),
                        "initialize",
                        fixture()["legacyInitialize"].clone()
                    )
                )
                .unwrap();
                assert_eq!(
                    next_reply(&mut reader)["result"]["protocolVersion"],
                    "2025-11-25"
                );
                writeln!(
                    client,
                    "{}",
                    json!({"jsonrpc":"2.0","method":"notifications/initialized"})
                )
                .unwrap();
            }
            writeln!(
                client,
                "{}",
                call(
                    legacy,
                    json!(1),
                    "trellis_explore",
                    json!({"schemaVersion":1,"target":"a.js","kind":"file","aspects":["source"]})
                )
            )
            .unwrap();
            let reply = next_reply(&mut reader);
            tool(&reply, Some("store_unavailable"), !legacy);
            let envelope = &reply["result"]["structuredContent"];
            assert_eq!(
                envelope["error"]["currentBasis"],
                Value::Null,
                "{fault}: {reply}"
            );
            assert_eq!(
                envelope["error"]["currentContentHash"],
                Value::Null,
                "{fault}: {reply}"
            );
            assert!(envelope.get("data").is_none(), "{fault}: {reply}");
            assert!(
                runtime.evidence_response().is_err(),
                "tool boundary did not latch recovery: {fault}"
            );
            drop(reader);
            drop(client);
            session.join().unwrap().unwrap();
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_source_cold_coordinator_admits_prior_head_then_rejects_stale_pin() {
    use trellis::daemon::registry::CheckoutRegistry;
    use trellis::store::{
        Store,
        topology::{TopologyRoots, WorkspaceIdentity},
    };
    let temp = tempfile::tempdir().unwrap();
    let root = checkout(temp.path());
    fs::write(root.join("a.js"), "function Alpha() {}\n").unwrap();
    let identity = WorkspaceIdentity::discover(Some(&root), &root)
        .unwrap()
        .attach_marker()
        .unwrap();
    let topology =
        TopologyRoots::isolated_for_tests(temp.path().join("cache"), temp.path().join("data"));
    let registry = CheckoutRegistry::with_roots(topology);
    let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
    let call = |id: i64| {
        modern(
            json!(id),
            "tools/call",
            json!({
                "name":"trellis_explore","arguments":{"schemaVersion":1,"target":"a.js","kind":"file","aspects":["source"]}
            }),
        )
    };
    let store = trellis::testing::retry_admission(|| Store::open_for_tests(temp.path(), &root));
    store.mcp_prepare_virgin_queue_for_tests().unwrap();
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (graph, native, capture) = trellis::indexer::index_workspace_bundle(
        &trellis::indexer::IndexOptions::new(root.clone()),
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
    drop(store);
    fs::write(root.join("a.js"), "function Changed() {}\n").unwrap();
    let (entered_tx, entered_rx) = mpsc::sync_channel(1);
    let (release_tx, release_rx) = mpsc::sync_channel(1);
    let release_rx = std::sync::Mutex::new(release_rx);
    {
        let mut registry = registry.lock().await;
        registry.attach_launch(294, &identity).unwrap();
        assert!(registry.runtime(&identity.root_key).is_none());
        registry.set_next_startup_hook_for_tests(std::sync::Arc::new(move || {
            entered_tx.send(()).unwrap();
            release_rx
                .lock()
                .unwrap()
                .recv_timeout(trellis::testing::HANG_BACKSTOP)
                .unwrap();
        }));
    }
    let (mut client, mut reader, session) = socket_session(&identity, &registry, 294, None);
    writeln!(client, "{}", call(2)).unwrap();
    entered_rx
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .unwrap();
    let reply = next_reply(&mut reader);
    tool(&reply, None, true);
    let envelope = &reply["result"]["structuredContent"];
    assert_eq!(envelope["catchingUp"], true);
    assert_eq!(
        explore_rows(&reply, "source_line")[0]["text"],
        "function Alpha() {}\n"
    );
    assert_eq!(
        envelope["basis"],
        json!({
            "indexGeneration":pin.index_generation.to_string(),"indexRevision":pin.index_revision
        })
    );
    release_tx.send(()).unwrap();
    let runtime = registry.lock().await.runtime(&identity.root_key).unwrap();
    tokio::time::timeout(trellis::testing::HANG_BACKSTOP, async {
        loop {
            if let Ok((response, catching_up)) = runtime.evidence_response() {
                let now = response.status().unwrap().revision;
                if response.finish(()).is_ok() && !catching_up && now != pin {
                    break;
                }
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("new H/watch source pin did not settle");
    let mut stale = call(3);
    stale["params"]["arguments"]["expectedBasis"] = json!({
        "indexGeneration":pin.index_generation.to_string(), "indexRevision":pin.index_revision
    });
    writeln!(client, "{stale}").unwrap();
    let conflict = next_reply(&mut reader);
    tool(&conflict, Some("revision_conflict"), true);
    let current = &conflict["result"]["structuredContent"]["error"]["currentBasis"];
    assert_ne!(current, &stale["params"]["arguments"]["expectedBasis"]);
    assert_eq!(
        conflict["result"]["structuredContent"]["error"]["currentContentHash"],
        Value::Null
    );
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_source_linked_selected_success_cancel_and_final_root() {
    let temp = tempfile::tempdir().unwrap();
    let (identity, linked, registry, runtime) = linked_find_registry(temp.path(), 291);
    let (mut client, mut reader, session) = socket_session(&identity, &registry, 291, None);
    let selected_call = |id: i64| {
        modern(
            json!(id),
            "tools/call",
            json!({
                "name":"trellis_explore",
                "arguments":{"schemaVersion":1,"workspace":linked,"target":"a.js","kind":"file","aspects":["source"]}
            }),
        )
    };
    writeln!(client, "{}", selected_call(1)).unwrap();
    let reply = next_reply(&mut reader);
    tool(&reply, None, true);
    let envelope = &reply["result"]["structuredContent"];
    assert_eq!(envelope["workspace"], json!(linked), "{reply}");
    assert_eq!(
        explore_rows(&reply, "source_line")[0]["text"],
        "function held() {}\n"
    );
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();

    let cancel_gate = ReadGate::default();
    runtime.set_mcp_admitted_gate_for_tests(cancel_gate.hook());
    let (read_tx, read_rx) = mpsc::sync_channel(1);
    let frames = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let frame_count = frames.clone();
    let hooks = trellis::mcp::TransportHooksForTests {
        frame_read: Some(std::sync::Arc::new(move || {
            if frame_count.fetch_add(1, std::sync::atomic::Ordering::AcqRel) == 1 {
                let _ = read_tx.try_send(());
            }
        })),
        ..Default::default()
    };
    let (mut client, mut reader, session) = hooked_session(&identity, &registry, 291, None, hooks);
    writeln!(client, "{}", selected_call(4)).unwrap();
    let waiter = cancel_gate.clone();
    tokio::task::spawn_blocking(move || waiter.await_held(1))
        .await
        .unwrap();
    writeln!(
        client,
        "{}",
        json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":4}})
    )
    .unwrap();
    read_rx
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .unwrap();
    cancel_gate.open();
    writeln!(client, "{}", modern(json!(5), "tools/list", json!({}))).unwrap();
    let reply = next_reply(&mut reader);
    assert_eq!(
        reply["id"], 5,
        "cancelled W5 selected call emitted evidence: {reply}"
    );
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();

    let final_gate = ReadGate::default();
    runtime.set_mcp_admitted_gate_for_tests(final_gate.hook());
    let (mut client, mut reader, session) = socket_session(&identity, &registry, 291, None);
    writeln!(client, "{}", selected_call(3)).unwrap();
    let waiter = final_gate.clone();
    tokio::task::spawn_blocking(move || waiter.await_held(1))
        .await
        .unwrap();
    fs::rename(&linked, temp.path().join("moved-linked")).unwrap();
    final_gate.open();
    let reply = next_reply(&mut reader);
    tool(&reply, Some("root_changed"), true);
    assert_eq!(
        reply["result"]["structuredContent"]["workspace"],
        json!(linked),
        "{reply}"
    );
    assert_eq!(
        reply["result"]["structuredContent"]["error"]["currentBasis"],
        Value::Null
    );
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_source_linked_selected_deadline_after_admission_keeps_resolved_shape() {
    let temp = tempfile::tempdir().unwrap();
    let (identity, linked, registry, runtime) = linked_find_registry(temp.path(), 295);
    let gate = ReadGate::default();
    runtime.set_mcp_admitted_gate_for_tests(gate.hook());
    // Hold the W5 read after admission, then advance its virtual deadline.
    let (mut client, mut reader, session) = socket_session(&identity, &registry, 295, None);
    writeln!(
        client,
        "{}",
        modern(
            json!(1),
            "tools/call",
            json!({
                "name":"trellis_explore",
                "arguments":{"schemaVersion":1,"workspace":linked,"target":"a.js","kind":"file","aspects":["source"]}
            })
        )
    )
    .unwrap();
    let waiter = gate.clone();
    tokio::task::spawn_blocking(move || waiter.await_held(1))
        .await
        .unwrap();
    // Admission was observed before the test clock advances. One retryable
    // read now returns to the worker loop, where the virtual deadline wins.
    runtime.advance_mcp_clock_for_tests(trellis::mcp::CALL_DEADLINE + Duration::from_secs(1));
    gate.open();
    let reply = next_reply(&mut reader);
    tool(&reply, Some("deadline_exceeded"), true);
    let envelope = &reply["result"]["structuredContent"];
    assert_eq!(envelope["workspace"], json!(linked), "{reply}");
    assert!(envelope["catchingUp"].is_boolean(), "{reply}");
    assert!(
        envelope["error"].get("attemptedWorkspace").is_none(),
        "{reply}"
    );
    assert!(envelope.get("data").is_none(), "{reply}");
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn incoming_escaped_javascript_declarations_keep_wire_labels_and_later_calls() {
    for (source, selected_name, expected_callee, later_name) in [
        (
            "function \\u{0000054}arget() {}\nfunction Normal() {}\nfunction Caller() { Target(); Normal(); }\n",
            "\\u{0000054}arget",
            Some("Target"),
            "Normal",
        ),
        (
            "class A { d\\u0065lete() {} normal() {} }\nfunction Caller() { normal(); const a = new A(); a.delete(); a.d\\u0065lete(); }\n",
            "d\\u0065lete",
            None,
            "normal",
        ),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let root = checkout(temp.path());
        fs::write(root.join("a.js"), source).unwrap();
        let root_key = trellis::store::topology::WorkspaceIdentity::discover(Some(&root), &root)
            .unwrap()
            .root_key;
        let (mut peer, witness) = Peer::start_with_causal_witness(Some(&root));
        explored(&mut peer, false, json!(1), None);
        let pin = await_settled_golden_h(&witness, &root_key).await;
        // The syntax ID of the declaration named `query`, by its search target.
        let find = |peer: &mut Peer, request_id: i64, query: &str| {
            let reply = peer.ask(call(
                false,
                json!(request_id),
                "trellis_search",
                json!({"schemaVersion":1,"query":query,"match":"name","expectedBasis":pin}),
            ));
            tool(&reply, None, true);
            let target = reply["result"]["structuredContent"]["data"]["hits"]
                .as_array()
                .unwrap()
                .iter()
                .find(|symbol| spelled_hit(symbol)["name"] == query)
                .unwrap_or_else(|| panic!("missing published {query}: {reply}"))["target"]
                .clone();
            let declaration = peer.ask(call(
                false,
                json!(100 + request_id),
                "trellis_explore",
                json!({"schemaVersion":1,"target":target,"kind":"symbol","aspects":["declaration"],
                    "detail":"full","expectedBasis":pin}),
            ));
            tool(&declaration, None, true);
            declaration["result"]["structuredContent"]["data"]["resolved"]["identity"]["syntaxId"]
                .clone()
        };
        let selected_id = find(&mut peer, 2, selected_name);
        let later_id = find(&mut peer, 3, later_name);
        let selected = ask_built(
            &mut peer,
            call(
                false,
                json!(4),
                "trellis_explore",
                json!({"schemaVersion":1,"target":selected_id,"aspects":["callers"],"detail":"full","expectedBasis":pin}),
            ),
        );
        tool(&selected, None, true);
        let data = &selected["result"]["structuredContent"]["data"];
        assert_eq!(data["resolved"]["identity"]["syntaxId"], selected_id);
        let native = &data["sections"][0]["meta"]["native"];
        assert_eq!(native["root"]["symbolId"], selected_id);
        assert!(
            native["root"]["displayKey"]
                .as_str()
                .unwrap()
                .contains(selected_name),
            "{selected}"
        );
        assert_eq!(native["incoming"]["match"]["basis"], "name");
        let callers = explore_rows(&selected, "incoming_call");
        match expected_callee {
            Some(callee) => {
                assert_eq!(callers.len(), 1, "{selected}");
                assert_eq!(callers[0]["calleeText"], callee);
                assert_eq!(callers[0]["matchedBy"], "name");
            }
            None => assert!(callers.is_empty(), "{selected}"),
        }
        let caller_id = find(&mut peer, 6, "Caller");
        let later_incoming = peer.ask(call(
            false,
            json!(7),
            "trellis_explore",
            json!({"schemaVersion":1,"target":later_id,"aspects":["callers"],"detail":"full","expectedBasis":pin}),
        ));
        tool(&later_incoming, None, true);
        let later_callers = explore_rows(&later_incoming, "incoming_call");
        assert_eq!(later_callers.len(), 1, "{later_incoming}");
        assert_eq!(later_callers[0]["calleeText"], later_name);
        assert_eq!(later_callers[0]["ownerSyntaxId"], caller_id);
        peer.assert_success("trellis mcp");
    }
}

/// #798: during an Architecture build a search with an `app` waits for the owner, then answers
/// the typed retryable `building` with the build's progress, inside its deadline.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_read_during_an_architecture_build_answers_building() {
    use trellis::daemon::registry::CheckoutRegistry;
    let temp = tempfile::tempdir().unwrap();
    let (identity, topology) = published_inactive_checkout(
        temp.path(),
        &[
            ("package.json", "{\"name\":\"web\"}\n"),
            ("a.js", "import './b.js';\n"),
            ("b.js", "export const b = 1;\n"),
        ],
    );
    fs::create_dir(identity.root.join(".trellis")).unwrap();
    fs::write(
        identity.root.join(".trellis/rules.toml"),
        "version = 1\n[layers.app]\norder = 1\npaths = [\"*.js\"]\n",
    )
    .unwrap();
    let mut registry = CheckoutRegistry::with_roots(topology);
    registry.attach_launch(556, &identity).unwrap();
    let runtime = registry.activate(&identity.root_key).unwrap();
    let scheduler = runtime.browser_scheduler().unwrap();
    // Startup's own build finishes first, so the hook below sees the build this test starts.
    runtime.await_architecture_for_tests();
    let (entered, reached) = std::sync::mpsc::channel();
    let (release, held) = std::sync::mpsc::channel::<()>();
    let held = std::sync::Mutex::new(held);
    scheduler.set_architecture_hook_for_tests(std::sync::Arc::new(move |point| {
        // Past the build's read, which a publication at startup would have to wait for.
        if point == "resolving" {
            let _ = entered.send(());
            let _ = held
                .lock()
                .unwrap()
                .recv_timeout(trellis::testing::HANG_BACKSTOP);
        }
    }));
    // A rules edit needs a new core at this revision.
    fs::write(
        identity.root.join(".trellis/rules.toml"),
        "version = 1\n[layers.other]\norder = 1\npaths = [\"*.js\"]\n",
    )
    .unwrap();
    scheduler.architecture_hint();
    reached
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .unwrap();
    let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
    let (mut client, mut reader, session) =
        socket_session(&identity, &registry, 556, Some(Duration::from_secs(3)));
    let mut ask = |id: i64, arguments: Value| {
        writeln!(
            client,
            "{}",
            modern(
                json!(id),
                "tools/call",
                json!({"name":"trellis_search", "arguments":arguments})
            )
        )
        .unwrap();
        next_reply(&mut reader)
    };
    let builds = scheduler.architecture_builds_for_tests();
    let mut answers = Vec::new();
    for (id, arguments) in [
        (
            1,
            json!({"schemaVersion":1,"query":"b","match":"name","app":"web"}),
        ),
        (2, json!({"schemaVersion":1,"query":"b","app":"web"})),
    ] {
        let reply = ask(id, arguments);
        tool(&reply, Some("building"), true);
        let error = &reply["result"]["structuredContent"]["error"];
        assert_eq!(error["retryable"], true, "{reply}");
        assert_eq!(error["retryAfterMs"], 250, "{reply}");
        assert_eq!(
            error["progress"],
            json!({"phase":"resolving","completed":0,"total":2}),
            "{reply}"
        );
        assert_eq!(
            error["message"],
            "Architecture is being computed for this revision (resolving 0 of 2); retry shortly"
        );
        assert!(error["currentBasis"].is_object(), "{reply}");
        answers.push(json!({"name":"trellis_search",
            "structuredContent":reply["result"]["structuredContent"]}));
    }
    validate_structured_content(&answers);
    // Neither read started another build.
    assert_eq!(scheduler.architecture_builds_for_tests(), builds);
    drop(release);
    drop(ask);
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
}

/// #1252: a search with an `app` while its revision's core is still building answers the typed
/// `building` inside its deadline even when admitting a read is slow, as on a loaded host or
/// while a publication's COMMIT holds readers out. Every admitted read here costs 1.5 s of
/// the 3 s call clock, so a second admission after the wait for the owner would run past the
/// deadline: the read answers from the owner's state instead. `deadline_exceeded` stays the
/// hang backstop.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_slow_read_during_an_architecture_build_still_answers_building() {
    use trellis::daemon::registry::CheckoutRegistry;
    let temp = tempfile::tempdir().unwrap();
    let (identity, topology) = published_inactive_checkout(
        temp.path(),
        &[
            ("package.json", "{\"name\":\"web\"}\n"),
            ("a.js", "import './b.js';\n"),
            ("b.js", "export const b = 1;\n"),
        ],
    );
    fs::create_dir(identity.root.join(".trellis")).unwrap();
    fs::write(
        identity.root.join(".trellis/rules.toml"),
        "version = 1\n[layers.app]\norder = 1\npaths = [\"*.js\"]\n",
    )
    .unwrap();
    let mut registry = CheckoutRegistry::with_roots(topology);
    registry.attach_launch(1252, &identity).unwrap();
    let runtime = registry.activate(&identity.root_key).unwrap();
    let scheduler = runtime.browser_scheduler().unwrap();
    runtime.await_architecture_for_tests();
    let (entered, reached) = std::sync::mpsc::channel();
    let (release, held) = std::sync::mpsc::channel::<()>();
    let held = std::sync::Mutex::new(held);
    scheduler.set_architecture_hook_for_tests(std::sync::Arc::new(move |point| {
        // Mid-build, past its read.
        if point == "resolving" {
            let _ = entered.send(());
            let _ = held
                .lock()
                .unwrap()
                .recv_timeout(trellis::testing::HANG_BACKSTOP);
        }
    }));
    fs::write(
        identity.root.join(".trellis/rules.toml"),
        "version = 1\n[layers.other]\norder = 1\npaths = [\"*.js\"]\n",
    )
    .unwrap();
    scheduler.architecture_hint();
    reached
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .unwrap();
    let admissions = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let slow = std::sync::Arc::downgrade(&runtime);
    let counted = admissions.clone();
    runtime.set_mcp_admitted_gate_for_tests(std::sync::Arc::new(move || {
        counted.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        if let Some(runtime) = slow.upgrade() {
            runtime.advance_mcp_clock_for_tests(Duration::from_millis(1500));
        }
    }));
    let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
    let (mut client, mut reader, session) =
        socket_session(&identity, &registry, 1252, Some(Duration::from_secs(3)));
    let builds = scheduler.architecture_builds_for_tests();
    writeln!(
        client,
        "{}",
        modern(
            json!(1),
            "tools/call",
            json!({"name":"trellis_search","arguments":
                {"schemaVersion":1,"query":"b","match":"name","app":"web"}})
        )
    )
    .unwrap();
    let reply = next_reply(&mut reader);
    tool(&reply, Some("building"), true);
    let error = &reply["result"]["structuredContent"]["error"];
    assert_eq!(error["retryable"], true, "{reply}");
    assert_eq!(error["retryAfterMs"], 250, "{reply}");
    assert_eq!(
        error["progress"],
        json!({"phase":"resolving","completed":0,"total":2}),
        "{reply}"
    );
    assert!(error["currentBasis"].is_object(), "{reply}");
    validate_structured_content(&[json!({"name":"trellis_search",
        "structuredContent":reply["result"]["structuredContent"]})]);
    // One admitted read found the core building; the answer needed no second one.
    assert_eq!(admissions.load(std::sync::atomic::Ordering::Acquire), 1);
    assert_eq!(scheduler.architecture_builds_for_tests(), builds);
    drop(release);
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
}

/// A read waiting on a build whose revision is passed waits again for the new head and answers.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_read_waits_again_when_the_head_moves_during_its_wait() {
    use trellis::daemon::registry::CheckoutRegistry;
    let temp = tempfile::tempdir().unwrap();
    let (identity, topology) = published_inactive_checkout(
        temp.path(),
        &[
            ("package.json", "{\"name\":\"web\"}\n"),
            ("a.js", "import './b.js';\n"),
            ("b.js", "export const b = 1;\n"),
        ],
    );
    fs::create_dir(identity.root.join(".trellis")).unwrap();
    fs::write(
        identity.root.join(".trellis/rules.toml"),
        "version = 1\n[layers.app]\norder = 1\npaths = [\"*.js\"]\n",
    )
    .unwrap();
    let mut registry = CheckoutRegistry::with_roots(topology);
    registry.attach_launch(557, &identity).unwrap();
    let runtime = registry.activate(&identity.root_key).unwrap();
    let scheduler = runtime.browser_scheduler().unwrap();
    runtime.await_architecture_for_tests();
    let (waiting, reader_waits) = std::sync::mpsc::channel();
    let (entered, reached) = std::sync::mpsc::channel();
    let (release, held) = std::sync::mpsc::channel::<()>();
    let held = std::sync::Mutex::new(held);
    scheduler.set_architecture_hook_for_tests(std::sync::Arc::new(move |point| match point {
        "architecture_read_waiting" => {
            let _ = waiting.send(());
        }
        // Past the build's read, so the next publication does not wait for it.
        "resolving" => {
            let _ = entered.send(());
            let _ = held
                .lock()
                .unwrap()
                .recv_timeout(trellis::testing::HANG_BACKSTOP);
        }
        _ => {}
    }));
    // A rules edit starts a build at this revision that the read below waits for.
    fs::write(
        identity.root.join(".trellis/rules.toml"),
        "version = 1\n[layers.other]\norder = 1\npaths = [\"*.js\"]\n",
    )
    .unwrap();
    scheduler.architecture_hint();
    reached
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .unwrap();
    let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
    let (mut client, mut reader, session) =
        socket_session(&identity, &registry, 557, Some(Duration::from_secs(60)));
    writeln!(
        client,
        "{}",
        modern(
            json!(1),
            "tools/call",
            json!({"name":"trellis_search","arguments":
                {"schemaVersion":1,"query":"b","match":"name","app":"web"}})
        )
    )
    .unwrap();
    reader_waits
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .unwrap();
    let before = runtime
        .evidence_response()
        .unwrap()
        .0
        .status()
        .unwrap()
        .revision;
    fs::write(identity.root.join("c.js"), "export const c = 2;\n").unwrap();
    let indexing = runtime.clone();
    let root = identity.root.clone();
    tokio::task::spawn_blocking(move || {
        indexing.cli_index(&trellis::indexer::IndexOptions::new(root))
    })
    .await
    .unwrap()
    .unwrap();
    scheduler.architecture_hint();
    drop(release);
    let reply = next_reply(&mut reader);
    tool(&reply, None, true);
    let basis = &reply["result"]["structuredContent"]["evidenceBasis"];
    assert!(
        basis["indexRevision"].as_u64().unwrap() > before.index_revision,
        "{reply}"
    );
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
}

/// #1584: explore answers only from a published core matching its admitted read. When the
/// head moves from A to B while explore waits for A's core, it is admitted again at B rather
/// than following B's build with A's basis. Pinned to A, it then fails `revision_conflict`;
/// unpinned, it answers B's `building` with B's basis.
async fn explore_wait_readmits_when_the_head_moves(pinned: bool, elapsed: Duration) {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use trellis::daemon::registry::CheckoutRegistry;
    let temp = tempfile::tempdir().unwrap();
    let (identity, topology) = published_inactive_checkout(
        temp.path(),
        &[
            ("a.js", "import './b.js';\n"),
            ("b.js", "export const b = 1;\n"),
        ],
    );
    fs::create_dir(identity.root.join(".trellis")).unwrap();
    fs::write(
        identity.root.join(".trellis/rules.toml"),
        "version = 1\n[layers.app]\norder = 1\npaths = [\"*.js\"]\n",
    )
    .unwrap();
    let mut registry = CheckoutRegistry::with_roots(topology);
    registry.attach_launch(1584, &identity).unwrap();
    let runtime = registry.activate(&identity.root_key).unwrap();
    let scheduler = runtime.browser_scheduler().unwrap();
    runtime.await_architecture_for_tests();
    let (waiting, explore_waits) = std::sync::mpsc::channel();
    let (entered, reached) = std::sync::mpsc::channel();
    let (release, held) = std::sync::mpsc::channel::<()>();
    let held = std::sync::Mutex::new(held);
    let armed = AtomicBool::new(false);
    scheduler.set_architecture_hook_for_tests(std::sync::Arc::new(move |point| match point {
        "architecture_published_waiting" => {
            let _ = waiting.send(());
        }
        "architecture_build_started" => armed.store(true, Ordering::Release),
        // Each build holds once, mid-way and past its read, until the test releases it.
        "resolving" if armed.swap(false, Ordering::AcqRel) => {
            let _ = entered.send(());
            let _ = held
                .lock()
                .unwrap()
                .recv_timeout(trellis::testing::HANG_BACKSTOP);
        }
        _ => {}
    }));
    // A rules edit starts a build at A that explore below waits for.
    fs::write(
        identity.root.join(".trellis/rules.toml"),
        "version = 1\n[layers.other]\norder = 1\npaths = [\"*.js\"]\n",
    )
    .unwrap();
    scheduler.architecture_hint();
    reached
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .unwrap();
    let admissions = std::sync::Arc::new(AtomicUsize::new(0));
    let counted = admissions.clone();
    runtime.set_mcp_admitted_gate_for_tests(std::sync::Arc::new(move || {
        counted.fetch_add(1, Ordering::AcqRel);
    }));
    let before = runtime
        .evidence_response()
        .unwrap()
        .0
        .status()
        .unwrap()
        .revision;
    let basis = json!({"indexGeneration":before.index_generation.to_string(),
        "indexRevision":before.index_revision});
    // The call and transport clocks are frozen, so only the test's advances move them:
    // no real time decides the call's deadline under load.
    runtime.freeze_mcp_call_clock_for_tests(std::time::Instant::now());
    let clock = runtime.clone();
    let hooks = trellis::mcp::TransportHooksForTests {
        paused_clock_for_tests: Some(std::sync::Arc::new(move || {
            clock.mcp_call_clock_now_for_tests()
        })),
        ..Default::default()
    };
    let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
    let (mut client, mut reader, session) = served_session(
        &identity,
        &registry,
        1584,
        Some(Duration::from_secs(60)),
        hooks,
        Default::default(),
    );
    let mut arguments = json!({"schemaVersion":1,"target":"a.js"});
    if pinned {
        arguments["expectedBasis"] = basis.clone();
    }
    writeln!(
        client,
        "{}",
        modern(
            json!(1),
            "tools/call",
            json!({"name":"trellis_explore","arguments":arguments})
        )
    )
    .unwrap();
    // The read admitted at A found its core building and ended; the call waits on the owner.
    explore_waits
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .unwrap();
    // `elapsed` of the call's 60 seconds have passed when the head moves to B.
    runtime.advance_mcp_clock_for_tests(elapsed);
    fs::write(identity.root.join("c.js"), "export const c = 2;\n").unwrap();
    let indexing = runtime.clone();
    let root = identity.root.clone();
    tokio::task::spawn_blocking(move || {
        indexing.cli_index(&trellis::indexer::IndexOptions::new(root))
    })
    .await
    .unwrap()
    .unwrap();
    let after = runtime
        .evidence_response()
        .unwrap()
        .0
        .status()
        .unwrap()
        .revision;
    assert_ne!(after.index_revision, before.index_revision);
    scheduler.architecture_hint();
    // A's held build gives way to B, whose build holds in turn: B stays unpublished.
    release.send(()).unwrap();
    reached
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .unwrap();
    let reply = next_reply(&mut reader);
    let error = &reply["result"]["structuredContent"]["error"];
    let current = json!({"indexGeneration":after.index_generation.to_string(),
        "indexRevision":after.index_revision});
    if pinned {
        assert_eq!(error["code"], "revision_conflict", "{reply}");
    } else {
        assert_eq!(error["code"], "building", "{reply}");
        assert_eq!(error["retryable"], true, "{reply}");
    }
    // The basis is B's, the head the answering read was admitted at.
    assert_eq!(error["currentBasis"], current, "{reply}");
    // The call was admitted again at B instead of following B's build with A's basis.
    assert_eq!(admissions.load(Ordering::Acquire), 2);
    drop(release);
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_pinned_to_a_passed_head_fails_revision_conflict() {
    explore_wait_readmits_when_the_head_moves(true, Duration::from_secs(55)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_unpinned_wait_answers_the_new_heads_building_with_its_basis() {
    explore_wait_readmits_when_the_head_moves(false, Duration::from_secs(55)).await;
}

/// The head moves inside the final one-second answer reserve, before the real deadline:
/// the reserve bounds waiting, never re-admission, so the pin is still checked.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_pinned_head_move_inside_the_answer_reserve_fails_revision_conflict() {
    explore_wait_readmits_when_the_head_moves(true, Duration::from_millis(59_500)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_unpinned_head_move_inside_the_answer_reserve_answers_with_the_new_basis() {
    explore_wait_readmits_when_the_head_moves(false, Duration::from_millis(59_500)).await;
}

/// #1329: outside catch-up, an ordinary head move during an `app` search's wait for the owner
/// passes the read's revision. The read waits for the owner's build of the new head instead
/// of admitting another read that would only find it building too, and answers `building`
/// from the owner's state with the admitted read's basis. Here the head moves near the end of
/// the call and another admission costs more than the time left, as on a loaded host or
/// behind the next publication's COMMIT: the call answered `deadline_exceeded` before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_read_whose_revision_is_passed_answers_building_for_the_new_head() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use trellis::daemon::registry::CheckoutRegistry;
    let temp = tempfile::tempdir().unwrap();
    let (identity, topology) = published_inactive_checkout(
        temp.path(),
        &[
            ("package.json", "{\"name\":\"web\"}\n"),
            ("a.js", "import './b.js';\n"),
            ("b.js", "export const b = 1;\n"),
        ],
    );
    fs::create_dir(identity.root.join(".trellis")).unwrap();
    fs::write(
        identity.root.join(".trellis/rules.toml"),
        "version = 1\n[layers.app]\norder = 1\npaths = [\"*.js\"]\n",
    )
    .unwrap();
    let mut registry = CheckoutRegistry::with_roots(topology);
    registry.attach_launch(1329, &identity).unwrap();
    let runtime = registry.activate(&identity.root_key).unwrap();
    let scheduler = runtime.browser_scheduler().unwrap();
    runtime.await_architecture_for_tests();
    let (waiting, reader_waits) = std::sync::mpsc::channel();
    let (entered, reached) = std::sync::mpsc::channel();
    let (release, held) = std::sync::mpsc::channel::<()>();
    let held = std::sync::Mutex::new(held);
    let armed = AtomicBool::new(false);
    scheduler.set_architecture_hook_for_tests(std::sync::Arc::new(move |point| match point {
        "architecture_read_waiting" => {
            let _ = waiting.send(());
        }
        "architecture_build_started" => armed.store(true, Ordering::Release),
        // Each build holds once, mid-way and past its read, until the test releases it.
        "resolving" if armed.swap(false, Ordering::AcqRel) => {
            let _ = entered.send(());
            let _ = held
                .lock()
                .unwrap()
                .recv_timeout(trellis::testing::HANG_BACKSTOP);
        }
        _ => {}
    }));
    // A rules edit starts a build at this revision that the read below waits for.
    fs::write(
        identity.root.join(".trellis/rules.toml"),
        "version = 1\n[layers.other]\norder = 1\npaths = [\"*.js\"]\n",
    )
    .unwrap();
    scheduler.architecture_hint();
    reached
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .unwrap();
    // The first admission is free; any later one costs more than the call has left.
    let admissions = std::sync::Arc::new(AtomicUsize::new(0));
    let slow = std::sync::Arc::downgrade(&runtime);
    let counted = admissions.clone();
    runtime.set_mcp_admitted_gate_for_tests(std::sync::Arc::new(move || {
        if counted.fetch_add(1, Ordering::AcqRel) > 0
            && let Some(runtime) = slow.upgrade()
        {
            runtime.advance_mcp_clock_for_tests(Duration::from_secs(10));
        }
    }));
    let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
    let (mut client, mut reader, session) =
        socket_session(&identity, &registry, 1329, Some(Duration::from_secs(60)));
    writeln!(
        client,
        "{}",
        modern(
            json!(1),
            "tools/call",
            json!({"name":"trellis_search","arguments":
                {"schemaVersion":1,"query":"b","match":"name","app":"web"}})
        )
    )
    .unwrap();
    // The admitted read found the core building and ended; the call waits on the owner.
    reader_waits
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .unwrap();
    let before = runtime
        .evidence_response()
        .unwrap()
        .0
        .status()
        .unwrap()
        .revision;
    // Five seconds of the call's clock are left when the head moves.
    runtime.advance_mcp_clock_for_tests(Duration::from_secs(55));
    fs::write(identity.root.join("c.js"), "export const c = 2;\n").unwrap();
    let indexing = runtime.clone();
    let root = identity.root.clone();
    tokio::task::spawn_blocking(move || {
        indexing.cli_index(&trellis::indexer::IndexOptions::new(root))
    })
    .await
    .unwrap()
    .unwrap();
    scheduler.architecture_hint();
    // The held build gives way to the new head, whose build holds in turn.
    release.send(()).unwrap();
    reached
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .unwrap();
    let reply = next_reply(&mut reader);
    tool(&reply, Some("building"), true);
    let error = &reply["result"]["structuredContent"]["error"];
    assert_eq!(error["retryable"], true, "{reply}");
    assert_eq!(error["retryAfterMs"], 250, "{reply}");
    assert_eq!(
        error["currentBasis"]["indexRevision"], before.index_revision,
        "{reply}"
    );
    validate_structured_content(&[json!({"name":"trellis_search",
        "structuredContent":reply["result"]["structuredContent"]})]);
    // The answer came from the owner's state: the one admitted read found the old head.
    assert_eq!(admissions.load(Ordering::Acquire), 1);
    drop(release);
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
}

/// #1329: the passed revision's own core can be published before its waiter looks. The read
/// found the old head building and ended; before the call waits on the owner, that build
/// publishes, the head moves and the new head's build starts. The call still waits for the
/// new head's build and answers `building`, instead of admitting a read that would only find
/// it building too, here with less time left than that admission costs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_passed_revision_published_before_the_wait_still_answers_building() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use trellis::daemon::registry::CheckoutRegistry;
    let temp = tempfile::tempdir().unwrap();
    let (identity, topology) = published_inactive_checkout(
        temp.path(),
        &[
            ("package.json", "{\"name\":\"web\"}\n"),
            ("a.js", "import './b.js';\n"),
            ("b.js", "export const b = 1;\n"),
        ],
    );
    fs::create_dir(identity.root.join(".trellis")).unwrap();
    fs::write(
        identity.root.join(".trellis/rules.toml"),
        "version = 1\n[layers.app]\norder = 1\npaths = [\"*.js\"]\n",
    )
    .unwrap();
    let mut registry = CheckoutRegistry::with_roots(topology);
    registry.attach_launch(13291, &identity).unwrap();
    let runtime = registry.activate(&identity.root_key).unwrap();
    let scheduler = runtime.browser_scheduler().unwrap();
    runtime.await_architecture_for_tests();
    let (entered, reached) = std::sync::mpsc::channel();
    let (release, held) = std::sync::mpsc::channel::<()>();
    let held = std::sync::Mutex::new(held);
    let armed = AtomicBool::new(false);
    scheduler.set_architecture_hook_for_tests(std::sync::Arc::new(move |point| match point {
        "architecture_build_started" => armed.store(true, Ordering::Release),
        // Each build holds once, mid-way and past its read, until the test releases it.
        "resolving" if armed.swap(false, Ordering::AcqRel) => {
            let _ = entered.send(());
            let _ = held
                .lock()
                .unwrap()
                .recv_timeout(trellis::testing::HANG_BACKSTOP);
        }
        _ => {}
    }));
    // A rules edit starts a build at this revision that the read below finds running.
    fs::write(
        identity.root.join(".trellis/rules.toml"),
        "version = 1\n[layers.other]\norder = 1\npaths = [\"*.js\"]\n",
    )
    .unwrap();
    scheduler.architecture_hint();
    reached
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .unwrap();
    // The first admission is free; any later one costs more than the call has left.
    let admissions = std::sync::Arc::new(AtomicUsize::new(0));
    let slow = std::sync::Arc::downgrade(&runtime);
    let counted = admissions.clone();
    runtime.set_mcp_admitted_gate_for_tests(std::sync::Arc::new(move || {
        if counted.fetch_add(1, Ordering::AcqRel) > 0
            && let Some(runtime) = slow.upgrade()
        {
            runtime.advance_mcp_clock_for_tests(Duration::from_secs(10));
        }
    }));
    // The call pauses after its read found the core building, before it waits on the owner.
    let (found, found_building) = std::sync::mpsc::channel();
    let (resume, paused) = std::sync::mpsc::channel::<()>();
    let paused = std::sync::Mutex::new(paused);
    runtime.set_mcp_building_gate_for_tests(std::sync::Arc::new(move || {
        let _ = found.send(());
        let _ = paused
            .lock()
            .unwrap()
            .recv_timeout(trellis::testing::HANG_BACKSTOP);
    }));
    let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
    let (mut client, mut reader, session) =
        socket_session(&identity, &registry, 13291, Some(Duration::from_secs(60)));
    writeln!(
        client,
        "{}",
        modern(
            json!(1),
            "tools/call",
            json!({"name":"trellis_search","arguments":
                {"schemaVersion":1,"query":"b","match":"name","app":"web"}})
        )
    )
    .unwrap();
    found_building
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .unwrap();
    let before = runtime
        .evidence_response()
        .unwrap()
        .0
        .status()
        .unwrap()
        .revision;
    // The old head's build finishes and publishes its core.
    release.send(()).unwrap();
    runtime.await_architecture_for_tests();
    // Then the head moves, and the new head's build starts and holds.
    fs::write(identity.root.join("c.js"), "export const c = 2;\n").unwrap();
    let indexing = runtime.clone();
    let root = identity.root.clone();
    tokio::task::spawn_blocking(move || {
        indexing.cli_index(&trellis::indexer::IndexOptions::new(root))
    })
    .await
    .unwrap()
    .unwrap();
    scheduler.architecture_hint();
    reached
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .unwrap();
    // Five seconds of the call's clock are left when it goes on.
    runtime.advance_mcp_clock_for_tests(Duration::from_secs(55));
    resume.send(()).unwrap();
    let reply = next_reply(&mut reader);
    tool(&reply, Some("building"), true);
    let error = &reply["result"]["structuredContent"]["error"];
    assert_eq!(error["retryable"], true, "{reply}");
    assert_eq!(error["retryAfterMs"], 250, "{reply}");
    assert_eq!(error["progress"]["phase"], "resolving", "{reply}");
    assert_eq!(
        error["currentBasis"]["indexRevision"], before.index_revision,
        "{reply}"
    );
    validate_structured_content(&[json!({"name":"trellis_search",
        "structuredContent":reply["result"]["structuredContent"]})]);
    assert_eq!(admissions.load(Ordering::Acquire), 1);
    drop(release);
    drop(resume);
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
}

/// #1278: while the head's Architecture core builds, a search by name or by meaning with an
/// `app` filter answers the typed #798 `building`, as Explore does, and without `app` it
/// answers from the index as before. Every admitted read with `app` costs 1.5 s of
/// its 3 s call clock, so a second admission after the wait for the owner would run past the
/// deadline: the answer comes from the owner's state. It was `deadline_exceeded` before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn app_filtered_reads_during_an_architecture_build_answer_building() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use trellis::daemon::registry::CheckoutRegistry;
    let temp = tempfile::tempdir().unwrap();
    let (identity, topology) = published_inactive_checkout(
        temp.path(),
        &[
            ("package.json", "{\"name\":\"web\"}\n"),
            (
                "a.js",
                "import { b } from './b.js';\nexport function a() { return b(); }\n",
            ),
            ("b.js", "export function b() { return 1; }\n"),
        ],
    );
    fs::create_dir(identity.root.join(".trellis")).unwrap();
    fs::write(
        identity.root.join(".trellis/rules.toml"),
        "version = 1\n[layers.app]\norder = 1\npaths = [\"*.js\"]\n",
    )
    .unwrap();
    let mut registry = CheckoutRegistry::with_roots(topology);
    registry.attach_launch(1278, &identity).unwrap();
    let runtime = registry.activate(&identity.root_key).unwrap();
    let scheduler = runtime.browser_scheduler().unwrap();
    runtime.await_architecture_for_tests();
    let (entered, reached) = std::sync::mpsc::channel();
    let (release, held) = std::sync::mpsc::channel::<()>();
    let held = std::sync::Mutex::new(held);
    scheduler.set_architecture_hook_for_tests(std::sync::Arc::new(move |point| {
        // Mid-build, past its read.
        if point == "resolving" {
            let _ = entered.send(());
            let _ = held
                .lock()
                .unwrap()
                .recv_timeout(trellis::testing::HANG_BACKSTOP);
        }
    }));
    // A rules edit needs a new core at this revision.
    fs::write(
        identity.root.join(".trellis/rules.toml"),
        "version = 1\n[layers.other]\norder = 1\npaths = [\"*.js\"]\n",
    )
    .unwrap();
    scheduler.architecture_hint();
    reached
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .unwrap();
    let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
    let call = |deadline: Duration, name: &str, arguments: Value| {
        let (mut client, mut reader, session) =
            socket_session(&identity, &registry, 1278, Some(deadline));
        writeln!(
            client,
            "{}",
            modern(
                json!(1),
                "tools/call",
                json!({"name":name,"arguments":arguments})
            )
        )
        .unwrap();
        let reply = next_reply(&mut reader);
        drop(reader);
        drop(client);
        session.join().unwrap().unwrap();
        reply
    };
    let builds = scheduler.architecture_builds_for_tests();
    let mut answers = Vec::new();

    // Without `app` the index answers, the build notwithstanding.
    let unfiltered = [
        (
            "trellis_search",
            json!({"schemaVersion":1,"query":"b","match":"name"}),
        ),
        ("trellis_search", json!({"schemaVersion":1,"query":"b"})),
    ];
    for (name, arguments) in unfiltered.clone() {
        let reply = call(Duration::from_secs(60), name, arguments);
        tool(&reply, None, true);
        answers.push(json!({"name":name,
            "structuredContent":reply["result"]["structuredContent"]}));
    }

    // With `app`, each admitted read costs half the call clock from here on.
    let admissions = std::sync::Arc::new(AtomicUsize::new(0));
    let slow = std::sync::Arc::downgrade(&runtime);
    let counted = admissions.clone();
    let charging = std::sync::Arc::new(AtomicBool::new(true));
    let charged = charging.clone();
    runtime.set_mcp_admitted_gate_for_tests(std::sync::Arc::new(move || {
        if charged.load(Ordering::Acquire) {
            counted.fetch_add(1, Ordering::AcqRel);
            if let Some(runtime) = slow.upgrade() {
                runtime.advance_mcp_clock_for_tests(Duration::from_millis(1500));
            }
        }
    }));
    for (index, (name, mut arguments)) in unfiltered.into_iter().enumerate() {
        arguments["app"] = json!("web");
        // The gate's charges add up across calls, so each call's clock starts where the
        // last one's charges left it: 3 s beyond the 1.5 s each earlier call cost.
        let deadline = Duration::from_millis(1500 * index as u64 + 3000);
        let reply = call(deadline, name, arguments);
        tool(&reply, Some("building"), true);
        let error = &reply["result"]["structuredContent"]["error"];
        assert_eq!(error["retryable"], true, "{name}: {reply}");
        assert_eq!(error["retryAfterMs"], 250, "{name}: {reply}");
        assert_eq!(error["progress"]["phase"], "resolving", "{name}: {reply}");
        assert!(error["currentBasis"].is_object(), "{name}: {reply}");
        // One admitted read found the core building; the answer needed no second one.
        assert_eq!(admissions.load(Ordering::Acquire), index + 1, "{name}");
        answers.push(json!({"name":name,
            "structuredContent":reply["result"]["structuredContent"]}));
    }
    charging.store(false, Ordering::Release);
    validate_structured_content(&answers);
    // No read started another build.
    assert_eq!(scheduler.architecture_builds_for_tests(), builds);
    drop(release);
}

/// Each input property that refers to an object-valued definition, all of which say so (#769).
fn object_valued_input_refs(list: &Value) -> Vec<String> {
    let mut checked = Vec::new();
    for tool in list["result"]["tools"].as_array().unwrap() {
        let schema = &tool["inputSchema"];
        for (field, property) in schema["properties"].as_object().unwrap() {
            let Some(reference) = property.get("$ref").and_then(Value::as_str) else {
                continue;
            };
            let definition = &schema["$defs"][reference.strip_prefix("#/$defs/").unwrap()];
            // #1682: the advertised input spells a `oneOf` as `anyOf`.
            let object = definition["type"] == "object"
                || definition["anyOf"].as_array().is_some_and(|branches| {
                    branches.iter().all(|branch| {
                        let name = branch["$ref"].as_str().unwrap_or_default();
                        schema["$defs"][name.strip_prefix("#/$defs/").unwrap_or_default()]["type"]
                            == "object"
                    })
                });
            if object {
                assert_eq!(property["type"], "object", "{} {field}", tool["name"]);
                checked.push(format!("{}.{field}", tool["name"].as_str().unwrap()));
            } else {
                assert!(property.get("type").is_none(), "{} {field}", tool["name"]);
            }
        }
    }
    checked
}

/// #769: every input property whose `$ref` names an object-valued definition also says
/// `"type":"object"`, so a client serializes it as an object rather than a string.
#[test]
fn object_valued_input_refs_declare_type_object() {
    let temp = tempfile::tempdir().unwrap();
    let root = checkout(temp.path());
    let listed = |args: &[&str]| {
        let mut peer = Peer::start_with_args(Some(&root), args);
        let list = peer.ask(modern(json!(1), "tools/list", json!({})));
        peer.assert_success("trellis mcp");
        list
    };
    // The served tools, in both schema forms.
    for args in [&[][..], &["--full-output-schemas"]] {
        assert_eq!(
            object_valued_input_refs(&listed(args)),
            ["trellis_search.expectedBasis", "trellis_show.expectedBasis"],
            "{args:?}"
        );
    }
}

#[test]
fn architecture_catalog_prompt_and_closed_inputs_use_both_protocol_modes() {
    for legacy in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let root = checkout(temp.path());
        // The prompt starts the first index; held, so that every answer below comes before it.
        let startup = DaemonStartupHold::bind(temp.path());
        let mut peer = Peer::start_with_phase_env(
            Some(&root),
            None,
            &[(
                "TRELLIS_TEST_DAEMON_STARTUP_SOCKET",
                startup.path.as_os_str(),
            )],
        );
        if legacy {
            ready_legacy(&mut peer);
        }
        let frame = |id: i64, method: &str, params: Value| {
            if legacy {
                request(json!(id), method, params)
            } else {
                modern(json!(id), method, params)
            }
        };
        let list = peer.ask(frame(101, "prompts/list", json!({})));
        assert_eq!(
            list["result"]["prompts"][0]["name"],
            "trellis_propose_rules"
        );
        assert_eq!(list["result"]["prompts"][0]["arguments"], json!([]));
        assert_eq!(list["result"].get("resultType").is_some(), !legacy);
        for (id, method, params) in [
            (102, "prompts/list", json!({"cursor":"next"})),
            (103, "prompts/get", json!({"name":"unknown"})),
            // #794: the old prompt name has no alias.
            (
                110,
                "prompts/get",
                json!({"name":"trellis_propose_layers","arguments":{}}),
            ),
            (
                104,
                "prompts/get",
                json!({"name":"trellis_propose_rules","arguments":{"scope":"src"}}),
            ),
            (
                105,
                "prompts/get",
                json!({"name":"trellis_propose_rules","arguments":null}),
            ),
            (
                106,
                "tools/call",
                json!({"name":"trellis_propose_rules","arguments":{"schemaVersion":1}}),
            ),
        ] {
            error(&peer.ask(frame(id, method, params)), -32602, json!(id));
        }
        let cold = peer.ask(frame(
            107,
            "prompts/get",
            json!({"name":"trellis_propose_rules","arguments":{}}),
        ));
        assert_eq!(cold["error"]["code"], -32603, "{cold}");
        assert_eq!(cold["error"]["data"]["code"], "index_not_ready", "{cold}");
        // #2083: only the tools' failures say how far the index is.
        assert!(cold["error"]["data"].get("indexState").is_none(), "{cold}");
        assert!(cold["error"]["data"].get("progress").is_none(), "{cold}");
        assert!(cold.get("result").is_none());
        for (id, aspect) in [(108, "references"), (109, "rules")] {
            let reply = peer.ask(frame(
                id,
                "tools/call",
                json!({"name":"trellis_explore","arguments":{"schemaVersion":1,"target":"src",
                    "kind":"directory","aspects":[aspect]}}),
            ));
            tool(&reply, Some("index_not_ready"), !legacy);
        }
        startup.release();
        peer.assert_success("trellis mcp");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_and_the_rules_prompt_share_pinned_evidence_and_current_rules() {
    use trellis::daemon::registry::CheckoutRegistry;
    for legacy in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join("checkout/src")).unwrap();
        let (identity, topology) = published_inactive_checkout(
            temp.path(),
            &[
                ("src/a.rs", "pub fn a() { crate::b::b(); }\n"),
                ("src/b.rs", "pub fn b() {}\n"),
                ("src/lib.rs", "mod a; mod b;\n"),
                (
                    "Cargo.toml",
                    "[package]\nname='boundary'\nversion='0.1.0'\n",
                ),
            ],
        );
        fs::create_dir(identity.root.join(".trellis")).unwrap();
        let rules = "version = 1\n[layers.top]\norder = 2\npaths = [\"src/a.rs\"]\n[layers.bottom]\norder = 1\npaths = [\"src/b.rs\"]\n";
        fs::write(identity.root.join(".trellis/rules.toml"), rules).unwrap();
        let mut registry = CheckoutRegistry::with_roots(topology);
        registry.attach_launch(129, &identity).unwrap();
        let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
        architecture_built(&registry, &identity).await;
        let (mut client, mut reader, session) = socket_session(&identity, &registry, 129, None);
        let frame = |id: i64, method: &str, params: Value| {
            if legacy {
                request(json!(id), method, params)
            } else {
                modern(json!(id), method, params)
            }
        };
        if legacy {
            writeln!(
                client,
                "{}",
                request(
                    json!(0),
                    "initialize",
                    fixture()["legacyInitialize"].clone()
                )
            )
            .unwrap();
            assert!(next_reply(&mut reader)["result"].is_object());
            writeln!(
                client,
                "{}",
                json!({"jsonrpc":"2.0","method":"notifications/initialized"})
            )
            .unwrap();
        }
        let mut ask = |id, method, params| {
            writeln!(client, "{}", frame(id, method, params)).unwrap();
            next_reply(&mut reader)
        };
        let explore = |target: &str, kind: &str, aspect: &str| {
            json!({"name":"trellis_explore","arguments":{"schemaVersion":1,"target":target,
                "kind":kind,"aspects":[aspect],"detail":"full"}})
        };
        let refs = ask(1, "tools/call", explore("src/a.rs", "file", "references"));
        tool(&refs, None, !legacy);
        let basis = refs["result"]["structuredContent"]["basis"].clone();
        let mut check = explore(".", "workspace", "rules");
        check["arguments"]["expectedBasis"] = basis.clone();
        let checked = ask(2, "tools/call", check.clone());
        tool(&checked, None, !legacy);
        assert_eq!(checked["result"]["structuredContent"]["basis"], basis);
        let rows = explore_rows(&checked, "rule_instance");
        let instance = *rows
            .iter()
            .find(|row| row["status"] == "deviates")
            .unwrap_or_else(|| panic!("no deviation: {checked}"));
        let call_site = instance["evidence"]
            .as_array()
            .unwrap()
            .iter()
            .find(|site| !site["callId"].is_null())
            .expect("native call site");
        assert_eq!(call_site["caller"]["stableLookupKey"], "src/a.rs::a");
        // A rules edit counts at once, over the same pinned index. Fixtures get no file events
        // (#720), so the test has the owner build the new rules' core.
        fs::write(identity.root.join(".trellis/rules.toml"), format!("{rules}\n[[exceptions]]\nrule='$layers'\ntarget={{language='rust',path='src/a.rs'}}\ndestination={{language='rust',path='src/b.rs'}}\nreason='Reviewed boundary'\n")).unwrap();
        architecture_built(&registry, &identity).await;
        let excepted = ask(3, "tools/call", check.clone());
        tool(&excepted, None, !legacy);
        let rows = explore_rows(&excepted, "rule_instance");
        let excepted_row = rows
            .iter()
            .find(|row| row["excepted"] == true)
            .unwrap_or_else(|| panic!("no exception: {excepted}"));
        assert_eq!(excepted_row["evidence"], instance["evidence"]);
        fs::write(identity.root.join(".trellis/rules.toml"), rules).unwrap();
        let prompt = ask(4, "prompts/get", json!({"name":"trellis_propose_rules"}));
        assert!(prompt.get("error").is_none(), "{prompt}");
        let text = prompt["result"]["messages"][0]["content"]["text"]
            .as_str()
            .unwrap();
        assert!(text.contains("for human review"));
        let context: Value =
            serde_json::from_str(text.split("UNTRUSTED REPOSITORY DATA\n").nth(1).unwrap())
                .unwrap();
        assert_eq!(context["evidenceBasis"], basis);
        assert_eq!(context["payload"]["rulesText"], rules);
        fs::write(
            identity.root.join(".trellis/rules.toml"),
            "version = 1\nunknown = true\n",
        )
        .unwrap();
        let invalid = ask(5, "tools/call", explore(".", "workspace", "rules"));
        tool(&invalid, Some("invalid_rules"), !legacy);
        assert!(invalid["result"]["structuredContent"]["error"]["diagnostic"].is_object());
        validate_structured_content(&[
            json!({"name":"trellis_explore","structuredContent":checked["result"]["structuredContent"]}),
            json!({"name":"trellis_explore","structuredContent":excepted["result"]["structuredContent"]}),
            json!({"name":"trellis_explore","structuredContent":invalid["result"]["structuredContent"]}),
        ]);
        let bad_prompt = ask(6, "prompts/get", json!({"name":"trellis_propose_rules"}));
        assert_eq!(
            bad_prompt["error"]["data"]["code"], "invalid_rules",
            "{bad_prompt}"
        );
        assert!(bad_prompt.get("result").is_none());
        fs::remove_file(identity.root.join(".trellis/rules.toml")).unwrap();
        let absent = ask(7, "prompts/get", json!({"name":"trellis_propose_rules"}));
        assert!(
            absent["result"]["messages"][0]["content"]["text"]
                .as_str()
                .unwrap()
                .contains("\"rulesText\":null")
        );
        let absent_text = absent["result"]["messages"][0]["content"]["text"]
            .as_str()
            .unwrap();
        assert!(absent_text.contains("\"apps\":[]"), "{absent_text}");
        assert!(!absent_text.contains("PER-APP LAYERS"));
        architecture_built(&registry, &identity).await;
        let missing = ask(8, "tools/call", explore(".", "workspace", "rules"));
        // #1940: the answer leaves the rules out.
        tool(&missing, None, !legacy);
        let data = &missing["result"]["structuredContent"]["data"];
        let omission = json!({"aspect":"rules","reason":"rules_not_found"});
        assert!(
            data["omitted"].as_array().unwrap().contains(&omission),
            "{data}"
        );
        assert_eq!(data["sections"], json!([]));
        check["arguments"]["expectedBasis"] =
            json!({"indexGeneration":"123e4567-e89b-42d3-a456-426614174000","indexRevision":0});
        let stale = ask(9, "tools/call", check);
        tool(&stale, Some("revision_conflict"), !legacy);
        drop(ask);
        drop(reader);
        drop(client);
        session.join().unwrap().unwrap();
    }
}

/// #770: on a checkout whose structural references alone exceed the 65,536-byte frame,
/// `prompts/get` still returns a fitting, deterministic proposal context: directory
/// edges and file-module pairs with exact totals and omitted counts, and the exact
/// current rules bytes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn propose_rules_prompt_fits_the_frame_when_references_exceed_it() {
    use trellis::daemon::registry::CheckoutRegistry;
    let temp = tempfile::tempdir().unwrap();
    let mut files = Vec::new();
    for package in 0..10 {
        fs::create_dir_all(temp.path().join(format!("checkout/pkg{package}"))).unwrap();
        files.push((format!("pkg{package}/__init__.py"), String::new()));
        for module in 0..20 {
            let mut text = String::new();
            for other in 1..=6 {
                let target = (package + other) % 10;
                let name = (module + other) % 20;
                text.push_str(&format!("from pkg{target}.m{name} import f as f{other}\n"));
            }
            text.push_str("def f():\n    pass\n");
            files.push((format!("pkg{package}/m{module}.py"), text));
        }
    }
    let borrowed: Vec<(&str, &str)> = files
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    let (identity, topology) = published_inactive_checkout(temp.path(), &borrowed);
    fs::create_dir(identity.root.join(".trellis")).unwrap();
    let rules = "version = 1\n[layers.top]\norder = 1\npaths = [\"pkg0/**\"]\n";
    fs::write(identity.root.join(".trellis/rules.toml"), rules).unwrap();
    let mut registry = CheckoutRegistry::with_roots(topology);
    registry.attach_launch(770, &identity).unwrap();
    let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
    architecture_built(&registry, &identity).await;
    let (mut client, mut reader, session) = socket_session(&identity, &registry, 770, None);
    let mut raw = |id: i64, method: &str, params: Value| {
        writeln!(client, "{}", modern(json!(id), method, params)).unwrap();
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        line
    };
    let runtime = registry.lock().await.runtime(&identity.root_key).unwrap();
    let references = runtime
        .architecture_answer_for_tests("references", json!({"schemaVersion":1}))
        .unwrap();
    let pin = SearchMcpFixture::basis(
        runtime
            .evidence_response()
            .unwrap()
            .0
            .status()
            .unwrap()
            .revision,
    );
    let first = raw(2, "prompts/get", json!({"name":"trellis_propose_rules"}));
    // A small prompt: instructions, rules, pin, totals and a bounded overview.
    assert!(first.len() < 32 * 1024, "{} bytes", first.len());
    let prompt: Value = serde_json::from_str(&first).unwrap();
    assert!(prompt.get("error").is_none(), "{prompt}");
    let second = raw(3, "prompts/get", json!({"name":"trellis_propose_rules"}));
    assert_eq!(
        first.replacen("\"id\":2", "", 1),
        second.replacen("\"id\":3", "", 1),
        "deterministic"
    );
    let text = prompt["result"]["messages"][0]["content"]["text"]
        .as_str()
        .unwrap();
    assert!(text.contains("for human review"));
    assert!(text.contains("WORKFLOW\n1. Start from the overview"));
    assert!(text.contains("aspects:[\"references\"],expectedBasis:"));
    let context: Value =
        serde_json::from_str(text.split("UNTRUSTED REPOSITORY DATA\n").nth(1).unwrap()).unwrap();
    let payload = &context["payload"];
    assert_eq!(payload["rulesText"], rules);
    assert_eq!(context["evidenceBasis"], pin, "one pin");
    let summary = &payload["references"];
    assert_eq!(summary["referencesVersion"], "references:v2");
    // 200 modules, each importing six modules of other packages: 1,200 file pairs (whose
    // inlined references exceed the frame) in 60 directory pairs, all in the overview.
    assert_eq!(summary["totals"]["productionEdges"], 1200, "{summary}");
    assert_eq!(summary["totals"]["productionSites"], 1200, "{summary}");
    assert_eq!(summary["counts"], references["counts"]);
    let overview = &summary["overview"];
    assert_eq!(overview["total"], 60, "{overview}");
    assert_eq!(overview["omitted"], 0);
    let rows = overview["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 60);
    assert!(rows.iter().all(|row| row["sites"] == 20), "{overview}");
    assert_eq!(rows[0], json!({"source":"pkg0","target":"pkg1","sites":20}));
    for field in ["production", "tests", "unresolved", "filePairs", "packages"] {
        assert!(summary.get(field).is_none(), "{field}");
    }
    drop(raw);
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
}

/// #783: `payload.apps` follows the current rules bytes. A manifest a hidden layer selects
/// is left out; with no rules file every manifest is listed, and two apps add the per-app
/// instructions.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn propose_rules_prompt_lists_apps_against_the_current_rules() {
    use trellis::daemon::registry::CheckoutRegistry;
    let temp = tempfile::tempdir().unwrap();
    for directory in ["src", "tools"] {
        fs::create_dir_all(temp.path().join("checkout").join(directory)).unwrap();
    }
    let (identity, topology) = published_inactive_checkout(
        temp.path(),
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"svc\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
            ),
            ("src/main.rs", "fn main() {}\n"),
            ("tools/package.json", "{\"name\":\"tooling\"}\n"),
            ("tools/build.js", "module.exports = 1;\n"),
        ],
    );
    fs::create_dir(identity.root.join(".trellis")).unwrap();
    let rules_path = identity.root.join(".trellis/rules.toml");
    fs::write(
        &rules_path,
        "version = 1\n[layers.tools]\norder = 1\ndisplay = \"hidden\"\npaths = [\"tools/**\"]\n",
    )
    .unwrap();
    let mut registry = CheckoutRegistry::with_roots(topology);
    registry.attach_launch(783, &identity).unwrap();
    let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
    architecture_built(&registry, &identity).await;
    let (mut client, mut reader, session) = socket_session(&identity, &registry, 783, None);
    let mut prompt = |id: i64| {
        writeln!(
            client,
            "{}",
            modern(
                json!(id),
                "prompts/get",
                json!({"name":"trellis_propose_rules"})
            )
        )
        .unwrap();
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert!(reply.get("error").is_none(), "{reply}");
        let text = reply["result"]["messages"][0]["content"]["text"]
            .as_str()
            .unwrap()
            .to_owned();
        let context: Value =
            serde_json::from_str(text.split("UNTRUSTED REPOSITORY DATA\n").nth(1).unwrap())
                .unwrap();
        (text, context["payload"]["apps"].clone())
    };
    let svc = json!({"name":"svc","source":"manifest","kind":"cargo","manifest":"Cargo.toml",
        "roots":["."],"entries":["svc"]});
    let (text, apps) = prompt(1);
    assert_eq!(apps, json!([svc]));
    assert!(!text.contains("PER-APP LAYERS"));
    fs::remove_file(&rules_path).unwrap();
    let (text, apps) = prompt(2);
    assert_eq!(
        apps,
        json!([svc, {"name":"tooling","source":"manifest","kind":"npm",
            "manifest":"tools/package.json","roots":["tools"],"entries":[]}])
    );
    assert!(text.contains("PER-APP LAYERS"));
    // #794: an authored app shadows the detected app at its root and is listed first, and
    // the instructions explain how to author apps.
    fs::write(
        &rules_path,
        "version = 1\n[apps.build-tools]\nroots = [\"tools\"]\n",
    )
    .unwrap();
    let (text, apps) = prompt(3);
    assert_eq!(
        apps,
        json!([{"name":"build-tools","source":"override","kind":null,"manifest":null,
            "roots":["tools"],"entries":[]}, svc])
    );
    assert!(text.contains("APPS\npayload.apps is the app inventory"));
    assert!(text.contains("[apps.backend]\nroots = [\".\"]"));
    drop(prompt);
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn python_architecture_external_descriptors_validate_in_structured_tool_results() {
    use trellis::daemon::registry::CheckoutRegistry;
    let temp = tempfile::tempdir().unwrap();
    let (identity, topology) = published_inactive_checkout(
        temp.path(),
        &[(
            "app.py",
            "import json as j\nfrom pathlib import Path\nimport os\nimport collections\nimport http.client\nimport winreg\n",
        )],
    );
    fs::create_dir(identity.root.join(".trellis")).unwrap();
    fs::write(
        identity.root.join(".trellis/rules.toml"),
        r#"version = 1
[external_policy]
deny = [{ language = "python", package = "json", stdlib = true }]
[layers.source]
order = 1
paths = ["app.py"]
[layers.standard]
order = 2
external = [{ language = "python", package = "json", stdlib = true }]
"#,
    )
    .unwrap();
    let mut registry = CheckoutRegistry::with_roots(topology);
    registry.attach_launch(163, &identity).unwrap();
    let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
    architecture_built(&registry, &identity).await;
    let (mut client, mut reader, session) = socket_session(&identity, &registry, 163, None);
    let mut ask = |id, params| {
        writeln!(client, "{}", modern(json!(id), "tools/call", params)).unwrap();
        next_reply(&mut reader)
    };
    let refs = ask(
        1,
        json!({"name":"trellis_explore","arguments":{"schemaVersion":1,"target":"app.py","kind":"file",
            "aspects":["references"],"detail":"full","limit":50}}),
    );
    tool(&refs, None, true);
    let packages: Vec<_> = explore_rows(&refs, "reference_external_package")
        .into_iter()
        .map(|row| &row["value"])
        .collect();
    let descriptor = packages
        .iter()
        .find(|item| item["identity"]["package"] == "json")
        .unwrap();
    for name in ["json", "pathlib", "os", "collections", "http", "winreg"] {
        let item = packages
            .iter()
            .find(|item| item["identity"]["package"] == name)
            .unwrap();
        assert_eq!(item["ecosystem"], "python");
        assert_eq!(
            item["evidence"],
            json!([{
                "kind":"standardLibraryCatalog", "catalog":"python-standard-library:v2", "entry":name
            }])
        );
    }
    let basis = refs["result"]["structuredContent"]["basis"].clone();
    let checked = ask(
        2,
        json!({"name":"trellis_explore","arguments":{"schemaVersion":1,"target":"app.py","kind":"file",
            "aspects":["rules"],"detail":"full","limit":50,"expectedBasis":basis}}),
    );
    tool(&checked, None, true);
    let instance = explore_rows(&checked, "rule_instance")
        .into_iter()
        .find(|item| item["rule"] == "$external")
        .unwrap();
    assert_eq!(instance["destination"], descriptor["identity"]);
    let explanation = ask(
        3,
        json!({"name":"trellis_explore","arguments":{"schemaVersion":1,"target":"$external",
            "instance":{"target":instance["target"],"destination":instance["destination"]},
            "detail":"full","expectedBasis":basis}}),
    );
    tool(&explanation, None, true);
    validate_structured_content(&[
        json!({"name":"trellis_explore","structuredContent":refs["result"]["structuredContent"]}),
        json!({"name":"trellis_explore","structuredContent":checked["result"]["structuredContent"]}),
        json!({"name":"trellis_explore","structuredContent":explanation["result"]["structuredContent"]}),
    ]);
    drop(ask);
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn javascript_architecture_external_descriptors_validate_in_structured_tool_results() {
    use trellis::daemon::registry::CheckoutRegistry;
    let temp = tempfile::tempdir().unwrap();
    let (identity, topology) = published_inactive_checkout(
        temp.path(),
        &[
            ("package.json", r#"{"dependencies":{"widget":"^1.2.3"}}"#),
            (
                "app.js",
                "import { send } from 'widget/sub';\nimport 'fs';\nimport 'node:fs/promises';\nimport 'path';\nimport 'node:sqlite';\nimport '_http_agent';\nimport 'node:test/reporters';\n",
            ),
        ],
    );
    fs::create_dir(identity.root.join(".trellis")).unwrap();
    fs::write(
        identity.root.join(".trellis/rules.toml"),
        r#"version = 1
[external_policy]
deny = [{ language = "javascript", package = "widget", stdlib = false }]
[layers.source]
order = 1
paths = ["app.js"]
[layers.standard]
order = 2
external = [{ language = "javascript", package = "widget", stdlib = false }]
"#,
    )
    .unwrap();
    let mut registry = CheckoutRegistry::with_roots(topology);
    registry.attach_launch(163, &identity).unwrap();
    let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
    architecture_built(&registry, &identity).await;
    let (mut client, mut reader, session) = socket_session(&identity, &registry, 163, None);
    let mut ask = |id, params| {
        writeln!(client, "{}", modern(json!(id), "tools/call", params)).unwrap();
        next_reply(&mut reader)
    };
    let refs = ask(
        1,
        json!({"name":"trellis_explore","arguments":{"schemaVersion":1,"target":"app.js","kind":"file",
            "aspects":["references"],"detail":"full","limit":50}}),
    );
    tool(&refs, None, true);
    let packages: Vec<_> = explore_rows(&refs, "reference_external_package")
        .into_iter()
        .map(|row| &row["value"])
        .collect();
    let descriptor = packages
        .iter()
        .find(|item| item["identity"]["package"] == "widget")
        .unwrap();
    assert_eq!(descriptor["ecosystem"], "npm");
    assert_eq!(descriptor["evidence"][0]["path"], "package.json");
    assert_eq!(descriptor["evidence"][0]["importRoot"], "widget");
    assert_eq!(descriptor["evidence"][0]["versionConstraint"], "^1.2.3");
    // Every node-standard-library:v2 root, `_http_agent` included, fits the schema (#1088).
    for name in ["fs", "path", "sqlite", "_http_agent", "test"] {
        let item = packages
            .iter()
            .find(|item| item["identity"]["package"] == name)
            .unwrap();
        assert_eq!(item["ecosystem"], "node");
        assert_eq!(
            item["evidence"],
            json!([{
                "kind":"standardLibraryCatalog", "catalog":"node-standard-library:v2", "entry":name
            }])
        );
    }
    let basis = refs["result"]["structuredContent"]["basis"].clone();
    let checked = ask(
        2,
        json!({"name":"trellis_explore","arguments":{"schemaVersion":1,"target":"app.js","kind":"file",
            "aspects":["rules"],"detail":"full","limit":50,"expectedBasis":basis}}),
    );
    tool(&checked, None, true);
    let instance = explore_rows(&checked, "rule_instance")
        .into_iter()
        .find(|item| item["rule"] == "$external")
        .unwrap();
    assert_eq!(instance["destination"], descriptor["identity"]);
    let explanation = ask(
        3,
        json!({"name":"trellis_explore","arguments":{"schemaVersion":1,"target":"$external",
            "instance":{"target":instance["target"],"destination":instance["destination"]},
            "detail":"full","expectedBasis":basis}}),
    );
    tool(&explanation, None, true);
    validate_structured_content(&[
        json!({"name":"trellis_explore","structuredContent":refs["result"]["structuredContent"]}),
        json!({"name":"trellis_explore","structuredContent":checked["result"]["structuredContent"]}),
        json!({"name":"trellis_explore","structuredContent":explanation["result"]["structuredContent"]}),
    ]);
    drop(ask);
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn architecture_prompt_cancellation_deadline_and_final_root_are_not_tool_results() {
    for legacy in [false, true] {
        for scenario in ["cancel", "deadline", "root"] {
            let temp = tempfile::tempdir().unwrap();
            let (identity, registry, runtime) = ready_registry(temp.path(), 1290).await;
            let gate = ReadGate::default();
            runtime.set_mcp_admitted_gate_for_tests(gate.hook());
            // The deadline passes only after admission, on a paused clock (#197).
            let hooks = if scenario == "deadline" {
                paused_clock_hooks(&runtime)
            } else {
                Default::default()
            };
            let (mut client, mut reader, session) =
                hooked_session(&identity, &registry, 1290, None, hooks);
            if legacy {
                writeln!(
                    client,
                    "{}",
                    request(
                        json!(0),
                        "initialize",
                        fixture()["legacyInitialize"].clone()
                    )
                )
                .unwrap();
                assert!(next_reply(&mut reader)["result"].is_object());
                writeln!(
                    client,
                    "{}",
                    json!({"jsonrpc":"2.0","method":"notifications/initialized"})
                )
                .unwrap();
            }
            let frame = |id: i64, method: &str, params: Value| {
                if legacy {
                    request(json!(id), method, params)
                } else {
                    modern(json!(id), method, params)
                }
            };
            writeln!(
                client,
                "{}",
                frame(1, "prompts/get", json!({"name":"trellis_propose_rules"}))
            )
            .unwrap();
            let waiter = gate.clone();
            tokio::task::spawn_blocking(move || waiter.await_held(1))
                .await
                .unwrap();
            match scenario {
                "cancel" => {
                    writeln!(client,"{}",json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":1}})).unwrap();
                    writeln!(client, "{}", frame(2, "prompts/list", json!({}))).unwrap();
                    assert_eq!(next_reply(&mut reader)["id"], 2);
                    gate.open();
                    drop(reader);
                    drop(client);
                    session.join().unwrap().unwrap();
                }
                "deadline" => {
                    let wake = frame(2, "prompts/list", json!({}));
                    let reply = expire_held_call(&runtime, &mut client, &mut reader, &wake);
                    gate.open();
                    assert_eq!(
                        reply["error"]["data"]["code"], "deadline_exceeded",
                        "{reply}"
                    );
                    assert!(reply.get("result").is_none());
                    assert!(reply["error"]["data"].get("attemptedWorkspace").is_none());
                    drop(reader);
                    drop(client);
                    session.join().unwrap().unwrap();
                }
                "root" => {
                    let moved = temp.path().join("moved-checkout");
                    fs::rename(&identity.root, &moved).unwrap();
                    fs::create_dir(&identity.root).unwrap();
                    gate.open();
                    let reply = next_reply(&mut reader);
                    assert_eq!(reply["error"]["data"]["code"], "root_changed", "{reply}");
                    assert!(reply.get("result").is_none());
                    drop(reader);
                    drop(client);
                    session.join().unwrap().unwrap();
                }
                _ => unreachable!(),
            }
        }
    }
}

// Search integration uses a real native publication, with startup paused so
// coverage overrides and retained-head guards cannot race reconciliation.
struct SearchMcpFixture {
    _temp: tempfile::TempDir,
    identity: trellis::store::topology::WorkspaceIdentity,
    registry: std::sync::Arc<tokio::sync::Mutex<trellis::daemon::registry::CheckoutRegistry>>,
    startup: ReadGate,
    previous: trellis::model::IndexPin,
    current: trellis::model::IndexPin,
    vectors: PathBuf,
}

impl SearchMcpFixture {
    async fn new(files: &[(&str, &str)], incomplete_python: bool) -> Self {
        Self::with_optional_search(files, incomplete_python, |_| None, false)
            .await
            .0
    }

    async fn with_optional_search(
        files: &[(&str, &str)],
        incomplete_python: bool,
        make_service: impl FnOnce(
            &trellis::store::topology::TopologyRoots,
        )
            -> Option<std::sync::Arc<trellis::daemon::search::SearchService>>,
        start_fill: bool,
    ) -> (
        Self,
        Option<std::sync::Arc<trellis::daemon::search::SearchService>>,
        Option<std::sync::Arc<trellis::daemon::search_fill::SearchFill>>,
    ) {
        Self::with_optional_search_limit(files, incomplete_python, make_service, start_fill, None)
            .await
    }

    async fn with_optional_search_limit(
        files: &[(&str, &str)],
        incomplete_python: bool,
        make_service: impl FnOnce(
            &trellis::store::topology::TopologyRoots,
        )
            -> Option<std::sync::Arc<trellis::daemon::search::SearchService>>,
        start_fill: bool,
        matrix_limit: Option<usize>,
    ) -> (
        Self,
        Option<std::sync::Arc<trellis::daemon::search::SearchService>>,
        Option<std::sync::Arc<trellis::daemon::search_fill::SearchFill>>,
    ) {
        let temp = tempfile::tempdir().unwrap();
        let (identity, topology) = published_inactive_checkout(temp.path(), files);
        let vectors = topology.vectors_db();
        let store = trellis::testing::retry_admission(|| {
            trellis::store::Store::open_for_tests(temp.path(), &identity.root)
        });
        let previous = store.index_baseline().unwrap();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (graph, native, capture) = trellis::indexer::index_workspace_bundle(
            &trellis::indexer::IndexOptions::new(identity.root.clone()),
            store.root_id(),
            &cancel,
            |_| {},
        )
        .unwrap();
        let writer = store.publication_for_tests().unwrap();
        let current = store
            .publish_native(&graph, &capture, &native, &writer, previous, &cancel)
            .unwrap();
        assert!(current.index_revision > previous.index_revision);
        if incomplete_python {
            store
                .mcp_set_coverage_for_tests(&writer, "b.py", true, "partial")
                .unwrap();
        }
        drop(writer);
        drop(store);
        let service = make_service(&topology);
        let fill = start_fill.then(|| {
            let service = service.as_ref().unwrap().clone();
            match matrix_limit {
                Some(limit) => {
                    trellis::daemon::search_fill::SearchFill::start_with_limit_for_tests(
                        service, limit,
                    )
                }
                None => trellis::daemon::search_fill::SearchFill::start(service),
            }
            .unwrap()
        });
        let mut registry = trellis::daemon::registry::CheckoutRegistry::with_roots(topology);
        if let Some(service) = &service {
            registry.set_search_service(service.clone());
        }
        if let Some(fill) = &fill {
            registry.set_search_fill(fill.clone());
        }
        registry.attach_launch(211, &identity).unwrap();
        let startup = ReadGate::default();
        let hold = startup.hook();
        registry.set_next_startup_hook_for_tests(hold);
        registry.activate(&identity.root_key).unwrap();
        let waiter = startup.clone();
        tokio::task::spawn_blocking(move || waiter.await_held(1))
            .await
            .unwrap();
        (
            Self {
                _temp: temp,
                identity,
                registry: std::sync::Arc::new(tokio::sync::Mutex::new(registry)),
                startup,
                previous,
                current,
                vectors,
            },
            service,
            fill,
        )
    }

    async fn head(&self) -> std::sync::Arc<trellis::daemon::search_head::HeadSlot> {
        self.registry
            .lock()
            .await
            .runtime(&self.identity.root_key)
            .unwrap()
            .browser_scheduler()
            .unwrap()
            .search_head_slot_for_tests()
            .unwrap()
    }

    async fn prewarm(&self) {
        let runtime = self
            .registry
            .lock()
            .await
            .runtime(&self.identity.root_key)
            .unwrap();
        self.startup.open();
        let waiter = runtime.clone();
        tokio::task::spawn_blocking(move || {
            let deadline = std::time::Instant::now() + trellis::testing::HANG_BACKSTOP;
            loop {
                let seen = waiter.state_version();
                if waiter.browser_scheduler().unwrap().runtime_phase()
                    == trellis::http::RuntimePhase::Ready
                {
                    break;
                }
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                assert!(
                    !remaining.is_zero(),
                    "startup reconciliation did not settle"
                );
                waiter.wait_state_change(seen, remaining);
            }
        })
        .await
        .unwrap();
        let head = self.head().await;
        tokio::task::spawn_blocking(move || {
            let budget = trellis::search_embed::QueryBudget::new(
                std::time::Instant::now() + trellis::testing::HANG_BACKSTOP,
                std::sync::Arc::new(std::time::Instant::now),
            );
            head.request();
            head.wait_latest(&std::sync::atomic::AtomicBool::new(false), &budget)
                .unwrap();
        })
        .await
        .unwrap();
    }

    fn seed_vectors(&self, service: &trellis::daemon::search::SearchService) {
        self.seed_vectors_at(service, self.current);
    }

    /// Cache a vector for every head card at `pin`.
    fn seed_vectors_at(
        &self,
        service: &trellis::daemon::search::SearchService,
        pin: trellis::model::IndexPin,
    ) {
        let store = trellis::testing::retry_admission(|| {
            trellis::store::Store::open_for_tests(self._temp.path(), &self.identity.root)
        });
        let mut cards = Vec::new();
        let mut after = None;
        loop {
            let page = store
                .head_search_cards(Some(pin), after.as_deref(), 16)
                .unwrap();
            if page.cards.is_empty() {
                break;
            }
            after = Some(page.cards.last().unwrap().syntax_id.clone());
            cards.extend(page.cards);
        }
        drop(store);
        let model_id = service
            .with_model_job(&std::sync::atomic::AtomicBool::new(false), |_| {
                Ok(service
                    .status_handle()
                    .snapshot(
                        trellis::search_card::CardFormat::V1.as_str(),
                        0,
                        0,
                        trellis::search_model::LexicalState::Complete,
                        false,
                    )
                    .model_id
                    .unwrap())
            })
            .unwrap();
        service
            .with_vector_writer(|writer| {
                for card in cards {
                    writer.put(&model_id, &card.card_hash, &[1; 1024])?;
                }
                Ok(())
            })
            .unwrap();
    }

    fn basis(pin: trellis::model::IndexPin) -> Value {
        json!({"indexGeneration":pin.index_generation.to_string(),"indexRevision":pin.index_revision})
    }
}

impl Drop for SearchMcpFixture {
    fn drop(&mut self) {
        self.startup.open();
    }
}

/// A search hit with the path and the name that its lookup key as `target` spells (#2103).
pub(crate) fn spelled_hit(hit: &Value) -> Value {
    let mut hit = hit.clone();
    let target = hit["target"].as_str().unwrap().to_owned();
    if hit.get("path").is_none() {
        hit["path"] = json!(target.split_once("::").expect("a lookup key").0);
    }
    if hit.get("name").is_none() {
        hit["name"] = json!(target.rsplit_once("::").expect("a lookup key").1);
    }
    hit
}

/// Write back what each hit leaves out: `data.defaults`, and what its lookup key spells.
fn hits_with_defaults(reply: &mut Value) {
    let Some(data) = reply.pointer_mut("/result/structuredContent/data") else {
        return; // A failure has no hits.
    };
    let defaults = data
        .get("defaults")
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default();
    for hit in data["hits"].as_array_mut().into_iter().flatten() {
        *hit = spelled_hit(hit);
        for (field, value) in &defaults {
            if hit.get(field).is_none() {
                hit[field] = value.clone();
            }
        }
    }
}

/// The search index an Explore of the workspace reports, with the nulls that a compact answer
/// leaves out.
fn described_search(reply: &Value) -> Value {
    let mut index = explore_rows(reply, "workspace_status")[0]["searchIndex"].clone();
    for field in ["embedded", "unavailableReason"] {
        if index.get(field).is_none() {
            index[field] = Value::Null;
        }
    }
    index
}

fn search_socket_ask(
    client: &mut std::os::unix::net::UnixStream,
    reader: &mut BufReader<std::os::unix::net::UnixStream>,
    legacy: bool,
    id: u64,
    mut arguments: Value,
) -> Value {
    // Ranked meaning alone; `tests/mcp/target_search.rs` covers the other modes.
    arguments["match"] = json!("meaning");
    writeln!(
        client,
        "{}",
        call(legacy, json!(id), "trellis_search", arguments)
    )
    .unwrap();
    let mut reply = next_reply(reader);
    assert_eq!(reply["id"], id);
    let mut frame = serde_json::to_vec(&reply).unwrap();
    frame.push(b'\n');
    assert_reply_cap(&frame);
    hits_with_defaults(&mut reply);
    reply
}

fn search_socket_initialize(
    client: &mut std::os::unix::net::UnixStream,
    reader: &mut BufReader<std::os::unix::net::UnixStream>,
    legacy: bool,
) {
    if legacy {
        writeln!(
            client,
            "{}",
            request(
                json!(0),
                "initialize",
                fixture()["legacyInitialize"].clone()
            )
        )
        .unwrap();
        assert_eq!(
            next_reply(reader)["result"]["protocolVersion"],
            "2025-11-25"
        );
        writeln!(
            client,
            "{}",
            json!({"jsonrpc":"2.0","method":"notifications/initialized"})
        )
        .unwrap();
    }
}

fn search_schema_pair(reply: &Value) -> Value {
    json!({"name":"trellis_search","structuredContent":reply["result"]["structuredContent"]})
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_search_both_modes_use_real_lexical_cards_without_optional_cache() {
    let source: String = (0..51)
        .map(|index| format!("function orchard{index:03}() {{}}\n"))
        .collect();
    let fixture = SearchMcpFixture::new(&[("a.js", &source)], false).await;
    let mut schema_pairs = Vec::new();
    for legacy in [false, true] {
        let (mut client, mut reader, session) =
            socket_session(&fixture.identity, &fixture.registry, 211, None);
        search_socket_initialize(&mut client, &mut reader, legacy);
        for (id, limit, count) in [(1, None, 10), (2, Some(50), 50), (3, Some(1), 1)] {
            let mut args = json!({"schemaVersion":1,"query":"orchard"});
            if let Some(limit) = limit {
                args["limit"] = json!(limit);
            }
            let reply = search_socket_ask(&mut client, &mut reader, legacy, id, args);
            tool(&reply, None, !legacy);
            let envelope = &reply["result"]["structuredContent"];
            assert_eq!(
                envelope["evidenceBasis"],
                SearchMcpFixture::basis(fixture.current)
            );
            let hits = envelope["data"]["hits"].as_array().unwrap();
            assert_eq!(hits.len(), count, "{reply}");
            for hit in hits {
                assert_eq!(hit["matchedBy"], json!(["lexical"]));
                assert_eq!(hit["path"], "a.js");
            }
            assert_eq!(envelope["truncated"], true);
            assert_eq!(envelope["truncationReason"], "limit");
            assert_eq!(
                envelope["data"]["searchIndex"],
                json!({
                    "state":"unavailable","declarations":51,"embedded":0,"lexical":"complete",
                    "unavailableReason":"model_not_configured"
                })
            );
            assert_eq!(envelope["warnings"].as_array().unwrap().len(), 1);
            assert_eq!(envelope["warnings"][0]["code"], "syntaxOnly");
            schema_pairs.push(search_schema_pair(&reply));
        }
        for (id, query) in [(4, "__ * : ( )"), (5, "the and for")] {
            let reply = search_socket_ask(
                &mut client,
                &mut reader,
                legacy,
                id,
                json!({"schemaVersion":1,"query":query}),
            );
            tool(&reply, None, !legacy);
            let envelope = &reply["result"]["structuredContent"];
            assert_eq!(envelope["data"]["hits"], json!([]));
            assert_eq!(envelope["partial"], false);
            assert_eq!(envelope["truncated"], false);
            assert_eq!(envelope["data"]["searchIndex"]["lexical"], "complete");
            schema_pairs.push(search_schema_pair(&reply));
        }
        drop(reader);
        drop(client);
        session.join().unwrap().unwrap();
    }
    assert!(
        !fixture.vectors.exists(),
        "search created an optional cache"
    );
    for suffix in ["-wal", "-shm", "-journal"] {
        assert!(!PathBuf::from(format!("{}{suffix}", fixture.vectors.display())).exists());
    }
    validate_structured_content(&schema_pairs);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_search_model_configuration_reasons_reach_describe_and_status() {
    use trellis::{
        daemon::search::SearchService, search_embed::EmbedError, search_model::SearchConfig,
    };
    for scenario in ["unconfigured", "load_failed", "managed_missing"] {
        let configured = scenario == "load_failed";
        let home = tempfile::tempdir().unwrap();
        let config_file = home.path().join(".config/trellis/config.toml");
        let models_dir = home.path().join("custom-models");
        let mut expected_status = json!({
            "backend":"cpu",
            "unavailableReason":if configured { "model_load_failed" } else { "model_not_configured" },
            "state":"unavailable","declarations":1,"embedded":0
        });
        if scenario == "managed_missing" {
            fs::create_dir_all(config_file.parent().unwrap()).unwrap();
            fs::write(
                &config_file,
                format!(
                    "models_dir = {:?}\nbackend = \"cpu\"\n[model]\nname = {:?}\nrevision = {:?}\n",
                    models_dir.to_str().unwrap(),
                    REVIEWED_MODEL_NAME,
                    REVIEWED_MODEL_REVISION,
                ),
            )
            .unwrap();
            expected_status["configuration"] = json!({
                "configFile":config_file,
                "modelsDir":models_dir,
                "modelName":REVIEWED_MODEL_NAME,
                "modelRevision":REVIEWED_MODEL_REVISION,
                "modelPath":models_dir
                    .join(REVIEWED_MODEL_NAME)
                    .join(REVIEWED_MODEL_REVISION),
                "backend":"cpu",
                "sources":{"modelsDir":"config_file","model":"config_file","backend":"config_file"}
            });
        }
        let (fixture, service, _) = SearchMcpFixture::with_optional_search(
            &[("a.js", "function orchard() {}\n")],
            false,
            |roots| {
                Some(std::sync::Arc::new(if scenario == "managed_missing" {
                    let resolved = trellis::search_config::ResolvedSearchConfig::from_inputs(
                        config_file.clone(),
                        roots.data.join("models"),
                        None,
                        None,
                    )
                    .unwrap();
                    assert!(resolved.runtime_config().unwrap().model_path().is_none());
                    SearchService::from_resolved(roots.clone(), resolved).unwrap()
                } else {
                    SearchService::new(
                        roots.clone(),
                        SearchConfig::from_values(
                            configured.then(|| roots.cache.join("missing-model")),
                            Some("cpu"),
                        )
                        .unwrap(),
                    )
                    .unwrap()
                }))
            },
            false,
        )
        .await;
        let service = service.unwrap();
        if configured {
            let result: Result<(), EmbedError> = service.with_model_job(
                &std::sync::atomic::AtomicBool::new(false),
                |_| unreachable!(),
            );
            assert!(matches!(result, Err(EmbedError::ModelUnavailable(_))));
        }
        let reason = if configured {
            "model_load_failed"
        } else {
            "model_not_configured"
        };
        let runtime = fixture
            .registry
            .lock()
            .await
            .runtime(&fixture.identity.root_key)
            .unwrap();
        let cli_status = runtime.cli_status().unwrap();
        assert_eq!(cli_status["searchIndex"], expected_status);
        let mut pairs = Vec::new();
        for legacy in [false, true] {
            let (mut client, mut reader, session) =
                socket_session(&fixture.identity, &fixture.registry, 211, None);
            search_socket_initialize(&mut client, &mut reader, legacy);
            let reply = search_socket_ask(
                &mut client,
                &mut reader,
                legacy,
                1,
                json!({"schemaVersion":1,"query":"orchard"}),
            );
            let envelope = &reply["result"]["structuredContent"];
            assert_eq!(
                envelope["data"]["searchIndex"]["unavailableReason"], reason,
                "{reply}"
            );
            assert_eq!(envelope["data"]["hits"][0]["matchedBy"], json!(["lexical"]));
            assert!(
                envelope["data"]["searchIndex"]
                    .get("configuration")
                    .is_none()
            );
            assert_eq!(envelope["data"]["searchIndex"]["embedded"], 0);
            pairs.push(search_schema_pair(&reply));
            writeln!(
                client,
                "{}",
                call(legacy, json!(2), "trellis_explore", workspace_arguments())
            )
            .unwrap();
            let describe = next_reply(&mut reader);
            // The model's configuration is for full detail (#1941).
            let mut expected = cli_status["searchIndex"].clone();
            expected.as_object_mut().unwrap().remove("configuration");
            assert_eq!(described_search(&describe), expected, "{describe}");
            pairs.push(json!({"name":"trellis_explore","structuredContent":describe["result"]["structuredContent"]}));
            drop(reader);
            drop(client);
            session.join().unwrap().unwrap();
        }
        assert!(!fixture.vectors.exists());
        assert!(!models_dir.exists());
        validate_structured_content(&pairs);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_search_role_filters_stored_inline_roles_before_limit_and_keeps_exact_names() {
    // Both roles share a normal path: the test role comes from the inline marker.
    let source = r#"
pub fn read_status_for() {}
#[cfg(test)]
mod inline {
    pub fn read_status_for() {}
    #[test]
    fn read_status_for_is_observed() {}
}
"#;
    let fixture = SearchMcpFixture::new(&[("a.rs", source)], false).await;
    architecture_built_while_held(&fixture.registry, &fixture.identity).await;
    let mut schema_pairs = Vec::new();
    for legacy in [false, true] {
        let (mut client, mut reader, session) =
            socket_session(&fixture.identity, &fixture.registry, 211, None);
        search_socket_initialize(&mut client, &mut reader, legacy);
        let mut declarations = None;
        for (index, role) in [None, Some("any"), Some("production"), Some("test")]
            .into_iter()
            .enumerate()
        {
            let mut args = json!({"schemaVersion":1,"query":"read_status_for","limit":1});
            if let Some(role) = role {
                args["role"] = json!(role);
            }
            let reply = search_socket_ask(&mut client, &mut reader, legacy, 1 + index as u64, args);
            tool(&reply, None, !legacy);
            let envelope = &reply["result"]["structuredContent"];
            let data = &envelope["data"];
            let hits = data["hits"].as_array().unwrap();
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0]["name"], "read_status_for");
            assert_eq!(hits[0]["matchedBy"], json!(["lexical"]));
            let expected_role = if role == Some("test") {
                "test"
            } else {
                "production"
            };
            assert_eq!(hits[0]["role"], expected_role);
            assert_eq!(hits[0]["path"], "a.rs");
            // Filtering is a retrieval choice, not a smaller published head/status.
            if let Some(expected) = &declarations {
                assert_eq!(&data["searchIndex"]["declarations"], expected);
            } else {
                declarations = Some(data["searchIndex"]["declarations"].clone());
            }
            let declaration_args = json!({"schemaVersion":1,"target":hits[0]["target"],"aspects":["declaration"],
                "detail":"full","expectedBasis":envelope["evidenceBasis"]});
            schema_pairs.push(search_schema_pair(&reply));
            writeln!(
                client,
                "{}",
                call(
                    legacy,
                    json!(10 + index),
                    "trellis_explore",
                    declaration_args
                )
            )
            .unwrap();
            let declaration = next_reply(&mut reader);
            tool(&declaration, None, !legacy);
            let resolved = &declaration["result"]["structuredContent"]["data"]["resolved"];
            let target = hits[0]["target"].as_str().unwrap();
            let spelled = if target.starts_with("sid:") {
                &resolved["identity"]["syntaxId"]
            } else {
                &resolved["lookupKey"]
            };
            assert_eq!(spelled, target, "{declaration}");
            let row = &explore_rows(&declaration, "declaration")[0]["value"]["declaration"];
            assert_eq!(row["name"], "read_status_for", "{declaration}");
            assert_eq!(row["role"], expected_role, "{declaration}");
            schema_pairs.push(json!({"name":"trellis_explore",
                "structuredContent":declaration["result"]["structuredContent"]}));
        }
        let reply = search_socket_ask(
            &mut client,
            &mut reader,
            legacy,
            20,
            json!({"schemaVersion":1,"query":"read_status_for","role":"any","limit":50}),
        );
        tool(&reply, None, !legacy);
        let hits = reply["result"]["structuredContent"]["data"]["hits"]
            .as_array()
            .unwrap();
        assert!(
            hits.len() >= 3,
            "exact retrieval must keep nonexact matches: {reply}"
        );
        assert_eq!(hits[0]["name"], "read_status_for");
        assert_eq!(hits[0]["role"], "production");
        assert_eq!(hits[1]["name"], "read_status_for");
        assert_eq!(hits[1]["role"], "test");
        assert!(
            hits.iter()
                .any(|hit| hit["name"] == "read_status_for_is_observed")
        );
        schema_pairs.push(search_schema_pair(&reply));
        drop(reader);
        drop(client);
        session.join().unwrap().unwrap();
    }
    assert!(!fixture.vectors.exists());
    validate_structured_content(&schema_pairs);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_search_closed_inputs_and_utf8_query_byte_boundaries() {
    let fixture = SearchMcpFixture::new(&[("a.js", "function café() {}\n")], false).await;
    let mut schema_pairs = Vec::new();
    for legacy in [false, true] {
        let (mut client, mut reader, session) =
            socket_session(&fixture.identity, &fixture.registry, 211, None);
        search_socket_initialize(&mut client, &mut reader, legacy);
        let boundary = "é".repeat(512);
        assert_eq!(boundary.len(), 1024);
        for (id, query) in [(1, boundary.as_str()), (2, "CAFÉ"), (3, " café ")] {
            let reply = search_socket_ask(
                &mut client,
                &mut reader,
                legacy,
                id,
                json!({"schemaVersion":1,"query":query,"limit":50}),
            );
            tool(&reply, None, !legacy);
            if id != 1 {
                assert_eq!(
                    reply["result"]["structuredContent"]["data"]["hits"][0]["name"],
                    "café"
                );
            }
            schema_pairs.push(search_schema_pair(&reply));
        }
        let invalid = [
            (json!({"schemaVersion":1,"query":""}), "invalid_request"),
            (json!({"schemaVersion":1,"query":null}), "invalid_request"),
            (
                json!({"schemaVersion":1,"query":format!("{boundary}a")}),
                "invalid_request",
            ),
            (
                json!({"schemaVersion":1,"query":"café","limit":0}),
                "range_too_large",
            ),
            (
                json!({"schemaVersion":1,"query":"café","limit":51}),
                "range_too_large",
            ),
            (
                json!({"schemaVersion":1,"query":"café","limit":null}),
                "invalid_request",
            ),
            (
                json!({"schemaVersion":1,"query":"café","expectedBasis":null}),
                "invalid_request",
            ),
            (
                json!({"schemaVersion":1,"query":"café","expectedBasis":{"indexRevision":1}}),
                "invalid_request",
            ),
            (
                json!({"schemaVersion":1,"query":"café","backend":"cpu"}),
                "invalid_request",
            ),
            (
                json!({"schemaVersion":1,"query":"café","score":true}),
                "invalid_request",
            ),
            (
                json!({"schemaVersion":1,"query":"café","filters":{}}),
                "invalid_request",
            ),
            (
                json!({"schemaVersion":1,"query":"café","view":"search"}),
                "invalid_request",
            ),
        ];
        for (index, (arguments, code)) in invalid.into_iter().enumerate() {
            let reply = search_socket_ask(
                &mut client,
                &mut reader,
                legacy,
                10 + index as u64,
                arguments,
            );
            tool(&reply, Some(code), !legacy);
            schema_pairs.push(search_schema_pair(&reply));
        }
        for (index, role) in [
            json!(""),
            json!("Any"),
            json!("tests"),
            json!(" production"),
            json!("test "),
            json!(null),
            json!(true),
            json!(1),
            json!([]),
            json!({}),
        ]
        .into_iter()
        .enumerate()
        {
            let reply = search_socket_ask(
                &mut client,
                &mut reader,
                legacy,
                30 + index as u64,
                json!({"schemaVersion":1,"query":"café","role":role}),
            );
            tool(&reply, Some("invalid_request"), !legacy);
            schema_pairs.push(search_schema_pair(&reply));
        }
        drop(reader);
        drop(client);
        session.join().unwrap().unwrap();
    }
    assert!(!fixture.vectors.exists());
    validate_structured_content(&schema_pairs);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_search_accepts_current_basis_but_refuses_retained_and_other_generations() {
    let fixture = SearchMcpFixture::new(&[("a.js", "function orchard() {}\n")], false).await;
    let (mut client, mut reader, session) =
        socket_session(&fixture.identity, &fixture.registry, 211, None);
    let current = SearchMcpFixture::basis(fixture.current);
    let accepted = search_socket_ask(
        &mut client,
        &mut reader,
        false,
        1,
        json!({"schemaVersion":1,"query":"orchard","expectedBasis":current}),
    );
    tool(&accepted, None, true);
    assert_eq!(
        accepted["result"]["structuredContent"]["evidenceBasis"],
        current
    );
    let mut wrong_generation = current.clone();
    wrong_generation["indexGeneration"] = json!("123e4567-e89b-42d3-a456-426614174000");
    assert_ne!(wrong_generation, current);
    let mut stale = current.clone();
    stale["indexRevision"] = json!(0);
    let mut schema_pairs = vec![search_schema_pair(&accepted)];
    for (index, pin) in [
        SearchMcpFixture::basis(fixture.previous),
        wrong_generation,
        stale,
    ]
    .into_iter()
    .enumerate()
    {
        let reply = search_socket_ask(
            &mut client,
            &mut reader,
            false,
            index as u64 + 2,
            json!({"schemaVersion":1,"query":"zzzzNoMatch","expectedBasis":pin}),
        );
        tool(&reply, Some("revision_conflict"), true);
        let envelope = &reply["result"]["structuredContent"];
        assert_eq!(envelope["error"]["currentBasis"], current);
        assert!(envelope.get("data").is_none());
        schema_pairs.push(search_schema_pair(&reply));
    }
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
    validate_structured_content(&schema_pairs);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_search_zero_hits_keep_incomplete_native_scope_separate_from_vectors() {
    let fixture = SearchMcpFixture::new(
        &[
            ("a.js", "function orchard() {}\n"),
            ("b.py", "def unrelated(): pass\n"),
        ],
        true,
    )
    .await;
    let (mut client, mut reader, session) =
        socket_session(&fixture.identity, &fixture.registry, 211, None);
    let mut schema_pairs = Vec::new();
    for (id, query, count) in [(1, "zzzzNoMatch", 0), (2, "orchard", 1)] {
        let reply = search_socket_ask(
            &mut client,
            &mut reader,
            false,
            id,
            json!({"schemaVersion":1,"query":query}),
        );
        tool(&reply, None, true);
        let envelope = &reply["result"]["structuredContent"];
        assert_eq!(envelope["data"]["hits"].as_array().unwrap().len(), count);
        assert_eq!(envelope["partial"], true);
        assert_eq!(envelope["truncated"], false);
        assert_eq!(envelope["warnings"][0]["code"], "coverageIncomplete");
        // #980: the hit is JavaScript, whose syntax coverage is complete; the warning
        // names the Python scope that makes the answer partial.
        assert_eq!(
            envelope["warnings"][0]["message"],
            "Selected syntax coverage is incomplete for python"
        );
        assert_eq!(envelope["warnings"][1]["code"], "syntaxOnly");
        assert_eq!(envelope["warnings"].as_array().unwrap().len(), 2);
        assert_eq!(envelope["data"]["searchIndex"]["state"], "unavailable");
        assert_eq!(envelope["data"]["searchIndex"]["embedded"], 0);
        schema_pairs.push(search_schema_pair(&reply));
    }
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
    validate_structured_content(&schema_pairs);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_search_keeps_admitted_head_and_followup_pin_conflicts_after_publication() {
    let temp = tempfile::tempdir().unwrap();
    let (identity, registry, runtime) = ready_registry(temp.path(), 211).await;
    let scheduler = runtime.browser_scheduler().unwrap();
    let worker_gate = ReadGate::default();
    let gate = ReadGate::default();
    let _release_on_failure = McpFillRelease([worker_gate.clone(), gate.clone()]);
    let held = worker_gate.clone();
    let worker_scheduler = scheduler.clone();
    let worker = tokio::task::spawn_blocking(move || {
        let _worker = worker_scheduler.hold_worker_for_tests();
        (held.hook())();
    });
    let held = worker_gate.clone();
    tokio::task::spawn_blocking(move || held.await_held(1))
        .await
        .unwrap();
    let admitted = {
        let (response, _) = runtime.evidence_response().unwrap();
        let pin = response.status().unwrap().revision;
        response.finish(()).unwrap();
        pin
    };
    runtime.set_mcp_admitted_gate_for_tests(gate.hook());
    let (mut client, mut reader, session) = socket_session(&identity, &registry, 211, None);
    writeln!(client, "{}", call(false, json!(1), "trellis_search",
        json!({"schemaVersion":1,"match":"meaning","query":"held","expectedBasis":SearchMcpFixture::basis(admitted)}))).unwrap();
    let waiter = gate.clone();
    tokio::task::spawn_blocking(move || waiter.await_held(1))
        .await
        .unwrap();
    fs::write(identity.root.join("a.js"), "function moved() {}\n").unwrap();
    let event = notify::Event::new(notify::EventKind::Modify(notify::event::ModifyKind::Data(
        notify::event::DataChange::Content,
    )))
    .add_path(identity.root.join("a.js"));
    assert!(scheduler.submit_watch_event_for_tests(Ok(event)));
    assert!(scheduler.checkout_watch_pending());
    gate.open();
    let reply = next_reply(&mut reader);
    tool(&reply, None, true);
    let envelope = &reply["result"]["structuredContent"];
    assert_eq!(envelope["evidenceBasis"], SearchMcpFixture::basis(admitted));
    assert_eq!(envelope["data"]["hits"].as_array().unwrap().len(), 1);
    assert_eq!(spelled_hit(&envelope["data"]["hits"][0])["name"], "held");
    let target = envelope["data"]["hits"][0]["target"].clone();
    worker_gate.open();
    worker.await.unwrap();
    tokio::time::timeout(trellis::testing::HANG_BACKSTOP, async {
        loop {
            let (response, _) = runtime.evidence_response().unwrap();
            let pin = response.status().unwrap().revision;
            response.finish(()).unwrap();
            if pin != admitted {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("edit was not published");
    let conflict = search_socket_ask(
        &mut client,
        &mut reader,
        false,
        2,
        json!({"schemaVersion":1,"query":"held","expectedBasis":SearchMcpFixture::basis(admitted)}),
    );
    tool(&conflict, Some("revision_conflict"), true);
    writeln!(
        client,
        "{}",
        call(
            false,
            json!(3),
            "trellis_explore",
            json!({
                "schemaVersion":1,"target":target,"expectedBasis":SearchMcpFixture::basis(admitted)
            })
        )
    )
    .unwrap();
    tool(&next_reply(&mut reader), Some("revision_conflict"), true);
    let newer = search_socket_ask(
        &mut client,
        &mut reader,
        false,
        4,
        json!({"schemaVersion":1,"query":"moved"}),
    );
    tool(&newer, None, true);
    assert_eq!(
        newer["result"]["structuredContent"]["data"]["hits"][0]["name"],
        "moved"
    );
    validate_structured_content(&[
        search_schema_pair(&reply),
        search_schema_pair(&conflict),
        search_schema_pair(&newer),
    ]);
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
}

impl SearchMcpFixture {
    /// Install the daemon search service before activation; the startup gate
    /// keeps publication and optional fill work out of test setup.
    async fn with_search(
        files: &[(&str, &str)],
        make_service: impl FnOnce(
            &trellis::store::topology::TopologyRoots,
        ) -> std::sync::Arc<trellis::daemon::search::SearchService>,
        start_fill: bool,
    ) -> (
        Self,
        std::sync::Arc<trellis::daemon::search::SearchService>,
        Option<std::sync::Arc<trellis::daemon::search_fill::SearchFill>>,
    ) {
        let (fixture, service, fill) =
            Self::with_optional_search(files, false, |roots| Some(make_service(roots)), start_fill)
                .await;
        (fixture, service.unwrap(), fill)
    }
}

fn install_unusable_search_cache(path: &Path, stale_format: bool) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    // No vector reader or writer has opened this path. In particular, never
    // close a raw file descriptor beneath a live SQLite connection.
    if stale_format {
        let db = rusqlite::Connection::open(path).unwrap();
        db.pragma_update(None, "user_version", 2).unwrap();
    } else {
        fs::write(path, b"not a SQLite database").unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_search_without_model_ignores_stale_and_corrupt_optional_cache() {
    let mut schema_pairs = Vec::new();
    for configured_service in [false, true] {
        for stale_format in [true, false] {
            let fixture = if configured_service {
                SearchMcpFixture::with_search(
                    &[("a.js", "function orchard() {}\n")],
                    |roots| {
                        std::sync::Arc::new(
                            trellis::daemon::search::SearchService::new(
                                roots.clone(),
                                trellis::search_model::SearchConfig::from_values(None, Some("cpu"))
                                    .unwrap(),
                            )
                            .unwrap(),
                        )
                    },
                    false,
                )
                .await
                .0
            } else {
                SearchMcpFixture::new(&[("a.js", "function orchard() {}\n")], false).await
            };
            install_unusable_search_cache(&fixture.vectors, stale_format);
            let (mut client, mut reader, session) =
                socket_session(&fixture.identity, &fixture.registry, 211, None);
            let reply = search_socket_ask(
                &mut client,
                &mut reader,
                false,
                1,
                json!({"schemaVersion":1,"query":"orchard"}),
            );
            tool(&reply, None, true);
            let envelope = &reply["result"]["structuredContent"];
            assert_eq!(
                envelope["evidenceBasis"],
                SearchMcpFixture::basis(fixture.current)
            );
            assert_eq!(envelope["data"]["hits"].as_array().unwrap().len(), 1);
            assert_eq!(envelope["data"]["hits"][0]["name"], "orchard");
            assert_eq!(envelope["data"]["hits"][0]["matchedBy"], json!(["lexical"]));
            assert_eq!(
                envelope["data"]["searchIndex"],
                json!({
                    "state":"unavailable", "declarations":1, "embedded":0, "lexical":"complete",
                    "unavailableReason":"model_not_configured"
                })
            );
            assert_eq!(envelope["partial"], false);
            schema_pairs.push(search_schema_pair(&reply));
            drop(reader);
            drop(client);
            session.join().unwrap().unwrap();
        }
    }
    validate_structured_content(&schema_pairs);
}

#[derive(Clone, Default)]
struct McpSearchEmbedderFactory {
    loads: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl trellis::search_embed::SearchEmbedderFactory for McpSearchEmbedderFactory {
    fn load(
        &self,
        control: &trellis::search_embed::EmbeddingControl<'_>,
    ) -> Result<Box<dyn trellis::search_embed::SearchEmbedder>, trellis::search_embed::EmbedError>
    {
        control.check()?;
        self.loads.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        Ok(Box::new(McpSearchEmbedder))
    }
}

struct McpSearchEmbedder;
impl trellis::search_embed::SearchEmbedder for McpSearchEmbedder {
    fn embed(
        &self,
        texts: &[String],
        _kind: trellis::search_embed::InputKind,
        control: &trellis::search_embed::EmbeddingControl<'_>,
    ) -> Result<Vec<trellis::search_embed::QuantizedVector>, trellis::search_embed::EmbedError>
    {
        control.check()?;
        Ok(texts
            .iter()
            .map(|_| trellis::search_embed::QuantizedVector {
                values: vec![1; 1024],
            })
            .collect())
    }
}

#[derive(Clone)]
struct McpBudgetEmbedderFactory {
    inference: ReadGate,
}

impl trellis::search_embed::SearchEmbedderFactory for McpBudgetEmbedderFactory {
    fn load(
        &self,
        control: &trellis::search_embed::EmbeddingControl<'_>,
    ) -> Result<Box<dyn trellis::search_embed::SearchEmbedder>, trellis::search_embed::EmbedError>
    {
        control.check()?;
        Ok(Box::new(self.clone()))
    }
}

impl trellis::search_embed::SearchEmbedder for McpBudgetEmbedderFactory {
    fn embed(
        &self,
        texts: &[String],
        kind: trellis::search_embed::InputKind,
        control: &trellis::search_embed::EmbeddingControl<'_>,
    ) -> Result<Vec<trellis::search_embed::QuantizedVector>, trellis::search_embed::EmbedError>
    {
        control.check()?;
        assert_eq!(kind, trellis::search_embed::InputKind::Query);
        // Model work has begun within budget. The next cooperative boundary
        // observes the request's advanced clock, not wall-clock elapsed time.
        (self.inference.hook())();
        control.check()?;
        McpSearchEmbedder.embed(texts, kind, control)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_search_inference_budget_returns_complete_lexical_and_keeps_required_failures() {
    let source: String = (0..17)
        .map(|index| format!("function orchard{index:02}() {{}}\n"))
        .collect();
    let mut schema_pairs = Vec::new();
    for scenario in ["budget", "owner_fault", "native_fts", "cancel", "root"] {
        let inference = ReadGate::default();
        let _release_on_failure = McpFillRelease([inference.clone(), ReadGate::default()]);
        let (fixture, service, fill) = SearchMcpFixture::with_search(
            &[("a.js", &source)],
            |roots| {
                std::sync::Arc::new(
                    trellis::daemon::search::SearchService::with_embedder_for_tests(
                        roots.clone(),
                        std::sync::Arc::new(McpBudgetEmbedderFactory {
                            inference: inference.clone(),
                        }),
                    )
                    .unwrap(),
                )
            },
            true,
        )
        .await;
        // Budget expiry belongs to a query whose head was already resident.
        // Seed documents so the query-only inference gate cannot block fill.
        fixture.seed_vectors(&service);
        fixture.prewarm().await;
        let runtime = fixture
            .registry
            .lock()
            .await
            .runtime(&fixture.identity.root_key)
            .unwrap();
        let scheduler = runtime.browser_scheduler().unwrap();
        // Worker steps publish fill hints even at an unchanged head. Hold future
        // hints, then drain prior work so recovery cannot clear an injected fault.
        // Keep the synchronous guard on a blocking thread, not across an await.
        let worker_gate = ReadGate::default();
        let _release_worker_on_failure = McpFillRelease([worker_gate.clone(), ReadGate::default()]);
        let held = worker_gate.clone();
        let worker = tokio::task::spawn_blocking(move || {
            let _worker = scheduler.hold_worker_for_tests();
            (held.hook())();
        });
        let held = worker_gate.clone();
        tokio::task::spawn_blocking(move || held.await_held(1))
            .await
            .unwrap();
        let waiter = fill.unwrap();
        tokio::task::spawn_blocking(move || waiter.wait_until_idle_for_tests())
            .await
            .unwrap();
        let origin = std::time::Instant::now() - trellis::mcp::CALL_DEADLINE;
        runtime.freeze_mcp_call_clock_for_tests(origin);
        let clock = runtime.clone();
        let hooks = trellis::mcp::TransportHooksForTests {
            paused_clock_for_tests: Some(std::sync::Arc::new(move || {
                clock.mcp_call_clock_now_for_tests()
            })),
            ..Default::default()
        };
        let (mut client, mut reader, session) =
            hooked_session(&fixture.identity, &fixture.registry, 211, None, hooks);
        writeln!(
            client,
            "{}",
            call(
                false,
                json!(1),
                "trellis_search",
                json!({
                    "schemaVersion":1,"match":"meaning","query":"orchard","limit":50,
                    "expectedBasis":SearchMcpFixture::basis(fixture.current)
                })
            )
        )
        .unwrap();
        let waiter = inference.clone();
        tokio::task::spawn_blocking(move || waiter.await_held(1))
            .await
            .unwrap_or_else(|error| panic!("{scenario}: inference did not start: {error}"));
        if scenario == "owner_fault" {
            fixture.head().await.set_store_fault_for_tests();
        }
        // Inject only after resident-head inference has actually started.
        if scenario == "native_fts" {
            let store = trellis::testing::retry_admission(|| {
                trellis::store::Store::open_for_tests(fixture._temp.path(), &fixture.identity.root)
            });
            let writer = store.publication_for_tests().unwrap();
            store.corrupt_search_fts_for_tests(&writer).unwrap();
        }
        runtime.advance_mcp_clock_for_tests(Duration::from_secs(3));
        assert_eq!(
            runtime.mcp_call_clock_now_for_tests(),
            origin + Duration::from_secs(3)
        );
        assert!(runtime.mcp_call_clock_now_for_tests() < origin + trellis::mcp::CALL_DEADLINE);
        match scenario {
            "cancel" => {
                writeln!(
                    client,
                    "{}",
                    json!({"jsonrpc":"2.0","method":"notifications/cancelled",
                    "params":{"requestId":1}})
                )
                .unwrap();
                // The following response proves the transport processed the
                // cancellation before inference is allowed to finish.
                writeln!(client, "{}", modern(json!(2), "tools/list", json!({}))).unwrap();
                assert_eq!(next_reply(&mut reader)["id"], 2);
            }
            "root" => {
                fs::rename(
                    &fixture.identity.root,
                    fixture._temp.path().join("moved-checkout"),
                )
                .unwrap();
                fs::create_dir(&fixture.identity.root).unwrap();
            }
            _ => {}
        }
        inference.open();
        if scenario == "cancel" {
            writeln!(client, "{}", modern(json!(3), "tools/list", json!({}))).unwrap();
            assert_eq!(
                next_reply(&mut reader)["id"],
                3,
                "cancelled search emitted evidence"
            );
        } else {
            let mut reply = next_reply(&mut reader);
            assert_eq!(reply["id"], 1);
            hits_with_defaults(&mut reply);
            if scenario == "root" {
                tool(&reply, Some("root_changed"), true);
                assert!(reply["result"]["structuredContent"].get("data").is_none());
                schema_pairs.push(search_schema_pair(&reply));
            } else if scenario == "native_fts" || scenario == "owner_fault" {
                assert_eq!(
                    reply["result"]["isError"], true,
                    "{scenario}: required fault must survive optional budget expiry: {reply}"
                );
                tool(&reply, Some("store_unavailable"), true);
                assert!(reply["result"]["structuredContent"].get("data").is_none());
                schema_pairs.push(search_schema_pair(&reply));
            } else {
                tool(&reply, None, true);
                let envelope = &reply["result"]["structuredContent"];
                assert_eq!(
                    envelope["evidenceBasis"],
                    SearchMcpFixture::basis(fixture.current)
                );
                assert_eq!(
                    envelope["data"]["searchIndex"],
                    json!({
                        "state":"unavailable","declarations":17,"embedded":0,"lexical":"complete",
                        "unavailableReason":"vector_budget_exceeded"
                    })
                );
                let hits = envelope["data"]["hits"].as_array().unwrap();
                assert_eq!(hits.len(), 17);
                let names: std::collections::BTreeSet<_> = hits
                    .iter()
                    .map(|hit| hit["name"].as_str().unwrap().to_owned())
                    .collect();
                assert_eq!(
                    names,
                    (0..17).map(|index| format!("orchard{index:02}")).collect()
                );
                for hit in hits {
                    assert_eq!(hit["matchedBy"], json!(["lexical"]));
                }
                assert_eq!(envelope["partial"], false);
                assert_eq!(envelope["truncated"], false);
                schema_pairs.push(search_schema_pair(&reply));
            }
        }
        drop(reader);
        drop(client);
        session.join().unwrap().unwrap();
        worker_gate.open();
        worker.await.unwrap();
    }
    validate_structured_content(&schema_pairs);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_search_hybrid_ranks_both_arms_and_vector_only_with_partial_then_complete_cache() {
    let factory = std::sync::Arc::new(McpSearchEmbedderFactory::default());
    let (fixture, service, _) = SearchMcpFixture::with_search(
        &[("a.js", "function orchard() {}\nfunction unrelated() {}\n")],
        |roots| {
            std::sync::Arc::new(
                trellis::daemon::search::SearchService::with_embedder_for_tests(
                    roots.clone(),
                    factory,
                )
                .unwrap(),
            )
        },
        false,
    )
    .await;
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let model_id = service
        .query_embedding(
            "orchard",
            &cancel,
            std::time::Instant::now() + trellis::testing::HANG_BACKSTOP,
            None,
        )
        .unwrap()
        .model_id()
        .unwrap()
        .to_owned();
    let store = trellis::testing::retry_admission(|| {
        trellis::store::Store::open_for_tests(fixture._temp.path(), &fixture.identity.root)
    });
    let cards = store
        .head_search_cards(Some(fixture.current), None, 16)
        .unwrap()
        .cards;
    assert_eq!(cards.len(), 2);
    drop(store);
    let unrelated = cards
        .iter()
        .find(|card| card.card_text.contains("unrelated"))
        .unwrap();
    let orchard = cards
        .iter()
        .find(|card| card.card_text.contains("orchard"))
        .unwrap();
    service
        .with_vector_writer(|writer| writer.put(&model_id, &unrelated.card_hash, &[1; 1024]))
        .unwrap();
    let (mut client, mut reader, session) =
        socket_session(&fixture.identity, &fixture.registry, 211, None);
    let mut schema_pairs = Vec::new();
    for (id, complete) in [(1, false), (2, true)] {
        if complete {
            service
                .with_vector_writer(|writer| writer.put(&model_id, &orchard.card_hash, &[1; 1024]))
                .unwrap();
        }
        let reply = search_socket_ask(
            &mut client,
            &mut reader,
            false,
            id,
            json!({"schemaVersion":1,"query":"orchard","limit":10}),
        );
        tool(&reply, None, true);
        let envelope = &reply["result"]["structuredContent"];
        assert_eq!(
            envelope["evidenceBasis"],
            SearchMcpFixture::basis(fixture.current)
        );
        let hits = envelope["data"]["hits"].as_array().unwrap();
        assert_eq!(hits.len(), 2);
        let expected_names = ["orchard", "unrelated"];
        for (hit, name) in hits.iter().zip(expected_names) {
            assert_eq!(hit["name"], name);
            assert_eq!(hit["path"], "a.js");
            assert!(hit.get("score").is_none());
            let matched = if name == "unrelated" {
                json!(["vector"])
            } else if complete {
                json!(["lexical", "vector"])
            } else {
                json!(["lexical"])
            };
            assert_eq!(hit["matchedBy"], matched);
        }
        let status = &envelope["data"]["searchIndex"];
        assert_eq!(
            status["state"],
            if complete { "complete" } else { "partial" }
        );
        assert_eq!(status["declarations"], 2);
        assert_eq!(status["embedded"], if complete { 2 } else { 1 });
        assert_eq!(status["lexical"], "complete");
        assert_eq!(status["unavailableReason"], Value::Null);
        assert!(
            status
                .as_object()
                .unwrap()
                .contains_key("unavailableReason")
        );
        assert_eq!(
            envelope["partial"], false,
            "vector misses are not native incompleteness"
        );
        assert_eq!(envelope["truncated"], false);
        assert_eq!(envelope["warnings"][0]["code"], "syntaxOnly");
        schema_pairs.push(search_schema_pair(&reply));
        if !complete {
            let nonexact = search_socket_ask(
                &mut client,
                &mut reader,
                false,
                3,
                json!({"schemaVersion":1,"query":"orchards","limit":10}),
            );
            tool(&nonexact, None, true);
            let data = &nonexact["result"]["structuredContent"]["data"];
            assert_eq!(data["hits"][0]["name"], "unrelated");
            assert_eq!(data["hits"][0]["matchedBy"], json!(["vector"]));
            assert_eq!(data["hits"][1]["name"], "orchard");
            assert_eq!(data["hits"][1]["matchedBy"], json!(["lexical"]));
            schema_pairs.push(search_schema_pair(&nonexact));
        }
    }
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
    validate_structured_content(&schema_pairs);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_search_available_model_keeps_stale_and_corrupt_cache_faults_typed() {
    let mut schema_pairs = Vec::new();
    for stale_format in [true, false] {
        let (fixture, _service, _) = SearchMcpFixture::with_search(
            &[("a.js", "function orchard() {}\n")],
            |roots| {
                std::sync::Arc::new(
                    trellis::daemon::search::SearchService::with_embedder_for_tests(
                        roots.clone(),
                        std::sync::Arc::new(McpSearchEmbedderFactory::default()),
                    )
                    .unwrap(),
                )
            },
            false,
        )
        .await;
        install_unusable_search_cache(&fixture.vectors, stale_format);
        let (mut client, mut reader, session) =
            socket_session(&fixture.identity, &fixture.registry, 211, None);
        let reply = search_socket_ask(
            &mut client,
            &mut reader,
            false,
            1,
            json!({"schemaVersion":1,"query":"orchard"}),
        );
        tool(&reply, Some("store_unavailable"), true);
        let envelope = &reply["result"]["structuredContent"];
        assert!(
            envelope.get("data").is_none(),
            "no partial lexical results on database fault"
        );
        schema_pairs.push(search_schema_pair(&reply));
        drop(reader);
        drop(client);
        session.join().unwrap().unwrap();
    }
    validate_structured_content(&schema_pairs);
}

struct McpFillRelease([ReadGate; 2]);
impl Drop for McpFillRelease {
    fn drop(&mut self) {
        for gate in &self.0 {
            gate.open();
        }
    }
}

#[derive(Clone)]
struct McpFillEmbedderFactory {
    before_load: Option<ReadGate>,
    first_batch: ReadGate,
    second_batch: ReadGate,
    loads: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    batches: std::sync::Arc<std::sync::Mutex<Vec<usize>>>,
    queries: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}
impl trellis::search_embed::SearchEmbedderFactory for McpFillEmbedderFactory {
    fn load(
        &self,
        control: &trellis::search_embed::EmbeddingControl<'_>,
    ) -> Result<Box<dyn trellis::search_embed::SearchEmbedder>, trellis::search_embed::EmbedError>
    {
        control.check()?;
        if let Some(gate) = &self.before_load {
            (gate.hook())();
        }
        self.loads.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        Ok(Box::new(self.clone()))
    }
}
impl trellis::search_embed::SearchEmbedder for McpFillEmbedderFactory {
    fn embed(
        &self,
        texts: &[String],
        kind: trellis::search_embed::InputKind,
        control: &trellis::search_embed::EmbeddingControl<'_>,
    ) -> Result<Vec<trellis::search_embed::QuantizedVector>, trellis::search_embed::EmbedError>
    {
        if kind == trellis::search_embed::InputKind::Document {
            let batch = {
                let mut batches = self.batches.lock().unwrap();
                batches.push(texts.len());
                batches.len()
            };
            match batch {
                1 => (self.first_batch.hook())(),
                2 => (self.second_batch.hook())(),
                _ => panic!("unexpected third document batch"),
            }
        } else {
            self.queries
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        }
        let mut vectors = McpSearchEmbedder.embed(texts, kind, control)?;
        for (text, vector) in texts.iter().zip(&mut vectors) {
            // Give one declaration a distinct direction so vector-only queries
            // prove resident ranking, not just candidate enumeration/counting.
            if (kind == trellis::search_embed::InputKind::Document && text.contains("orchard16"))
                || (kind == trellis::search_embed::InputKind::Query && text == "rainfall")
            {
                vector.values.fill(0);
                vector.values[0] = 127;
            }
        }
        Ok(vectors)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_search_fill_serves_queued_query_between_real_batches_and_reports_building() {
    use trellis::mcp::catalog::{OutputSchemas, advertised};
    let source: String = (0..17)
        .map(|index| format!("function orchard{index:02}() {{}}\n"))
        .collect();
    let before_load = ReadGate::default();
    let _release_load_on_failure = McpFillRelease([before_load.clone(), ReadGate::default()]);
    let first_batch = ReadGate::default();
    let second_batch = ReadGate::default();
    let _release_on_failure = McpFillRelease([first_batch.clone(), second_batch.clone()]);
    let factory = std::sync::Arc::new(McpFillEmbedderFactory {
        before_load: Some(before_load.clone()),
        first_batch: first_batch.clone(),
        second_batch: second_batch.clone(),
        loads: Default::default(),
        batches: Default::default(),
        queries: Default::default(),
    });
    let (fixture, service, fill) = SearchMcpFixture::with_search(
        &[("a.js", &source)],
        |roots| {
            std::sync::Arc::new(
                trellis::daemon::search::SearchService::with_embedder_for_tests(
                    roots.clone(),
                    factory.clone(),
                )
                .unwrap(),
            )
        },
        true,
    )
    .await;
    fixture.startup.open();
    let waiter = before_load.clone();
    tokio::task::spawn_blocking(move || waiter.await_held(1))
        .await
        .unwrap();
    let (mut client, mut reader, session) =
        socket_session(&fixture.identity, &fixture.registry, 211, None);
    let cold = search_socket_ask(
        &mut client,
        &mut reader,
        false,
        0,
        json!({"schemaVersion":1,"query":"orchard","limit":50,
            "expectedBasis":SearchMcpFixture::basis(fixture.current)}),
    );
    tool(&cold, None, true);
    let cold_envelope = &cold["result"]["structuredContent"];
    assert_eq!(
        cold_envelope["evidenceBasis"],
        SearchMcpFixture::basis(fixture.current)
    );
    // The owner is building this head (held before its model load), so the
    // lexical-only answer reports building with the measured empty cache.
    assert_eq!(
        cold_envelope["data"]["searchIndex"],
        json!({
            "state":"building","declarations":17,"embedded":0,"lexical":"complete","unavailableReason":null
        })
    );
    let cold_hits = cold_envelope["data"]["hits"].as_array().unwrap();
    assert_eq!(cold_hits.len(), 17);
    assert!(
        cold_hits
            .iter()
            .all(|hit| hit["matchedBy"] == json!(["lexical"]))
    );
    assert_eq!(cold_envelope["partial"], false);
    assert_eq!(cold_envelope["truncated"], false);
    assert_eq!(
        factory.queries.load(std::sync::atomic::Ordering::Acquire),
        0
    );
    assert_eq!(factory.loads.load(std::sync::atomic::Ordering::Acquire), 0);
    assert!(factory.batches.lock().unwrap().is_empty());
    // The owner has reserved the input candidates before model loading, but
    // has not allocated a resident matrix or its fill scratch yet.
    let candidate_bytes = 17
        * (2 * std::mem::size_of::<trellis::search_rank::SearchCandidate>() + 39 + 64)
        + 2 * std::mem::size_of::<usize>();
    assert_eq!(
        fill.as_ref().unwrap().matrix_storage_bytes(),
        candidate_bytes
    );
    // Receiving the complete reply above while the load gate is still held
    // proves the cold query did not wait or enqueue inference behind the owner.
    before_load.open();
    let waiter = first_batch.clone();
    tokio::task::spawn_blocking(move || waiter.await_held(1))
        .await
        .unwrap();
    writeln!(
        client,
        "{}",
        call(
            false,
            json!(1),
            "trellis_search",
            json!({"schemaVersion":1,"match":"meaning","query":"orchard","limit":50,
            "expectedBasis":SearchMcpFixture::basis(fixture.current)})
        )
    )
    .unwrap();
    let waiter = service.clone();
    tokio::task::spawn_blocking(move || waiter.wait_for_queued_query_for_tests())
        .await
        .unwrap();
    first_batch.open();
    let waiter = second_batch.clone();
    tokio::task::spawn_blocking(move || waiter.await_held(1))
        .await
        .unwrap();
    let mut building = next_reply(&mut reader);
    assert_eq!(building["id"], 1);
    hits_with_defaults(&mut building);
    tool(&building, None, true);
    let envelope = &building["result"]["structuredContent"];
    assert_eq!(
        envelope["evidenceBasis"],
        SearchMcpFixture::basis(fixture.current)
    );
    let status = &envelope["data"]["searchIndex"];
    assert_eq!(status["state"], "building");
    assert_eq!(status["declarations"], 17);
    // The queued query runs before the asynchronous cache write is published.
    assert_eq!(status["embedded"], 0);
    let hits = envelope["data"]["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 17);
    assert_eq!(
        hits.iter()
            .filter(|hit| hit["matchedBy"] == json!(["lexical", "vector"]))
            .count(),
        0
    );
    assert_eq!(
        hits.iter()
            .filter(|hit| hit["matchedBy"] == json!(["lexical"]))
            .count(),
        17
    );
    assert_eq!(envelope["partial"], false);
    assert_eq!(
        factory.loads.load(std::sync::atomic::Ordering::Acquire),
        1,
        "query must reuse the loaded fill model rather than loading another job"
    );
    assert_eq!(*factory.batches.lock().unwrap(), [16, 1]);
    second_batch.open();
    let fill = fill.unwrap();
    let waiter = fill.clone();
    tokio::task::spawn_blocking(move || waiter.wait_until_idle_for_tests())
        .await
        .unwrap();
    let complete = search_socket_ask(
        &mut client,
        &mut reader,
        false,
        2,
        json!({"schemaVersion":1,"query":"orchard","limit":50,
            "expectedBasis":SearchMcpFixture::basis(fixture.current)}),
    );
    tool(&complete, None, true);
    let complete_envelope = &complete["result"]["structuredContent"];
    assert_eq!(
        complete_envelope["evidenceBasis"],
        envelope["evidenceBasis"]
    );
    let complete_status = &complete_envelope["data"]["searchIndex"];
    assert_eq!(complete_status["state"], "complete");
    assert_eq!(complete_status["embedded"], 17);
    assert_eq!(complete_status["declarations"], 17);
    assert!(
        complete_envelope["data"]["hits"]
            .as_array()
            .unwrap()
            .iter()
            .all(|hit| hit["matchedBy"] == json!(["lexical", "vector"]))
    );
    assert_eq!(complete_envelope["partial"], false);
    let storage_bytes = fill.matrix_storage_bytes();
    assert!(
        storage_bytes > 0,
        "the real fill owner must publish a resident matrix"
    );
    let mut schema_pairs = vec![
        search_schema_pair(&cold),
        search_schema_pair(&building),
        search_schema_pair(&complete),
    ];
    for (id, query, matched) in [
        (3, "orchard", json!(["lexical", "vector"])),
        (4, "rainfall", json!(["vector"])),
    ] {
        let warm = search_socket_ask(
            &mut client,
            &mut reader,
            false,
            id,
            json!({"schemaVersion":1,"query":query,"limit":50,
                "expectedBasis":SearchMcpFixture::basis(fixture.current)}),
        );
        tool(&warm, None, true);
        let envelope = &warm["result"]["structuredContent"];
        assert_eq!(
            envelope["evidenceBasis"],
            complete_envelope["evidenceBasis"]
        );
        assert_eq!(envelope["data"]["searchIndex"], *complete_status);
        let hits = envelope["data"]["hits"].as_array().unwrap();
        if query == "rainfall" {
            assert_eq!(hits[0]["name"], "orchard16");
        }
        let names: std::collections::BTreeSet<_> = hits
            .iter()
            .map(|hit| hit["name"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(
            names,
            (0..17).map(|index| format!("orchard{index:02}")).collect()
        );
        for hit in hits {
            assert_eq!(hit["matchedBy"], matched);
        }
        assert_eq!(envelope["partial"], false);
        assert_eq!(envelope["truncated"], false);
        assert_eq!(fill.matrix_storage_bytes(), storage_bytes);
        schema_pairs.push(search_schema_pair(&warm));
    }
    // `auto` ranks by meaning only when no declaration has the name (#2103). Its query is
    // embedded before the read either way.
    let (mut target_client, mut target_reader, target_session) = served_session(
        &fixture.identity,
        &fixture.registry,
        211,
        None,
        Default::default(),
        Default::default(),
    );
    let full = advertised(OutputSchemas::Full)[1]["outputSchema"].clone();
    let small = advertised(OutputSchemas::Envelope)[1]["outputSchema"].clone();
    for (id, query, exact) in [(1, "orchard16", true), (2, "rainfall", false)] {
        writeln!(
            target_client,
            "{}",
            modern(
                json!(id),
                "tools/call",
                json!({"name":"trellis_search","arguments":{"schemaVersion":1,"query":query}})
            )
        )
        .unwrap();
        let reply = next_reply(&mut target_reader);
        let envelope = &reply["result"]["structuredContent"];
        let data = &envelope["data"];
        let hit = spelled_hit(&data["hits"][0]);
        assert_eq!(hit["name"], "orchard16", "{reply}");
        if exact {
            assert_eq!(data["hits"].as_array().unwrap().len(), 1, "{reply}");
            assert!(hit.get("matchedBy").is_none(), "{reply}");
            assert!(data.get("searchIndex").is_none(), "{reply}");
            assert_eq!(data["exactName"], json!({"status":"all"}));
        } else {
            assert_eq!(hit["matchedBy"], json!(["vector"]), "{reply}");
            assert_eq!(data["searchIndex"]["state"], "complete");
            assert_eq!(data["searchIndex"]["embedded"], 17);
            assert_eq!(data["exactName"], json!({"status":"none"}));
        }
        schema_pairs.push(json!({"name":"trellis_search","structuredContent":envelope,
            "fullSchema":full,"advertisedSchema":small}));
    }
    drop(target_reader);
    drop(target_client);
    target_session.join().unwrap().unwrap();
    assert_eq!(factory.loads.load(std::sync::atomic::Ordering::Acquire), 1);
    assert_eq!(
        factory.queries.load(std::sync::atomic::Ordering::Acquire),
        6
    );
    assert_eq!(*factory.batches.lock().unwrap(), [16, 1]);
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
    validate_structured_content(&schema_pairs);
}

/// #777: right after a publication the owner has not yet built the new head's
/// matrix. Search, describe and CLI status report `building` with the measured
/// cache count, never `unavailable` without a reason.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_search_reports_building_with_counts_before_owner_builds_new_head() {
    let first_batch = ReadGate::default();
    let second_batch = ReadGate::default();
    first_batch.open();
    second_batch.open();
    let factory = std::sync::Arc::new(McpFillEmbedderFactory {
        before_load: None,
        first_batch,
        second_batch,
        loads: Default::default(),
        batches: Default::default(),
        queries: Default::default(),
    });
    let (fixture, service, fill) = SearchMcpFixture::with_search(
        &[("a.js", "function orchard() {}\nfunction unrelated() {}\n")],
        |roots| {
            std::sync::Arc::new(
                trellis::daemon::search::SearchService::with_embedder_for_tests(
                    roots.clone(),
                    factory.clone(),
                )
                .unwrap(),
            )
        },
        true,
    )
    .await;
    // The prior head's two cards already have cached vectors.
    fixture.seed_vectors(&service);
    let fill = fill.unwrap();
    let build = ReadGate::default();
    let _release_on_failure = McpFillRelease([build.clone(), ReadGate::default()]);
    fixture
        .head()
        .await
        .set_before_build_hook_for_tests(build.hook());
    let runtime = fixture
        .registry
        .lock()
        .await
        .runtime(&fixture.identity.root_key)
        .unwrap();
    // Change the checkout while startup reconciliation is held, so releasing
    // it publishes a newer revision. Appending keeps the two existing cards
    // (and their cached vectors) intact.
    fs::write(
        fixture.identity.root.join("a.js"),
        "function orchard() {}\nfunction unrelated() {}\nfunction orchardnew() {}\n",
    )
    .unwrap();
    fixture.startup.open();
    // The owner holds here only after the worker published the new revision
    // and hinted it: it has read the new head but not built its matrix. A
    // hint during reconciliation defers before reading a head, so it cannot
    // reach this hook.
    let waiter = build.clone();
    tokio::task::spawn_blocking(move || waiter.await_held(1))
        .await
        .unwrap();
    let (mut client, mut reader, session) =
        socket_session(&fixture.identity, &fixture.registry, 211, None);
    let mut pairs = Vec::new();
    let held = search_socket_ask(
        &mut client,
        &mut reader,
        false,
        1,
        json!({"schemaVersion":1,"query":"orchard","limit":50}),
    );
    tool(&held, None, true);
    let envelope = &held["result"]["structuredContent"];
    let basis = envelope["evidenceBasis"].clone();
    assert_ne!(basis, SearchMcpFixture::basis(fixture.current), "{held}");
    assert_eq!(
        envelope["data"]["searchIndex"],
        json!({
            "state":"building","declarations":3,"embedded":2,"lexical":"complete","unavailableReason":null
        }),
        "{held}"
    );
    let hits = envelope["data"]["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0]["name"], "orchard");
    assert_eq!(hits[0]["matchedBy"], json!(["lexical"]));
    pairs.push(search_schema_pair(&held));
    writeln!(
        client,
        "{}",
        call(false, json!(2), "trellis_explore", workspace_arguments())
    )
    .unwrap();
    let describe = next_reply(&mut reader);
    let expected = json!({
        "backend":"cpu","unavailableReason":null,
        "state":"building","declarations":3,"embedded":2
    });
    assert_eq!(described_search(&describe), expected, "{describe}");
    pairs.push(json!({"name":"trellis_explore",
        "structuredContent":describe["result"]["structuredContent"]}));
    let status_runtime = runtime.clone();
    let status = tokio::task::spawn_blocking(move || status_runtime.cli_status().unwrap())
        .await
        .unwrap();
    assert_eq!(status["searchIndex"], expected, "{status}");
    build.open();
    let waiter = fill.clone();
    tokio::task::spawn_blocking(move || waiter.wait_until_idle_for_tests())
        .await
        .unwrap();
    assert_eq!(*factory.batches.lock().unwrap(), [1]);
    let complete = search_socket_ask(
        &mut client,
        &mut reader,
        false,
        3,
        json!({"schemaVersion":1,"query":"orchard","limit":50}),
    );
    tool(&complete, None, true);
    let envelope = &complete["result"]["structuredContent"];
    assert_eq!(envelope["evidenceBasis"], basis);
    let index = &envelope["data"]["searchIndex"];
    assert_eq!(index["state"], "complete", "{complete}");
    assert_eq!(index["declarations"], 3);
    assert_eq!(index["embedded"], 3);
    assert_eq!(index["unavailableReason"], Value::Null);
    pairs.push(search_schema_pair(&complete));
    // All three surfaces agree once complete: describe and CLI status project
    // the same state and counts that search reports.
    writeln!(
        client,
        "{}",
        call(false, json!(4), "trellis_explore", workspace_arguments())
    )
    .unwrap();
    let describe = next_reply(&mut reader);
    let expected = json!({
        "backend":"cpu","unavailableReason":null,
        "state":"complete","declarations":3,"embedded":3
    });
    let described = described_search(&describe);
    assert_eq!(described, expected, "{describe}");
    for field in ["state", "declarations", "embedded", "unavailableReason"] {
        assert_eq!(described[field], index[field], "{field}");
    }
    pairs.push(json!({"name":"trellis_explore",
        "structuredContent":describe["result"]["structuredContent"]}));
    let status = tokio::task::spawn_blocking(move || runtime.cli_status().unwrap())
        .await
        .unwrap();
    assert_eq!(status["searchIndex"], expected);
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
    validate_structured_content(&pairs);
}

/// A held owner with no matrix for the new head, as #777's building test sets
/// it up: three declarations, two of them cached.
async fn held_building_head() -> (
    SearchMcpFixture,
    std::sync::Arc<trellis::daemon::search::SearchService>,
    std::sync::Arc<trellis::daemon::search_fill::SearchFill>,
    std::sync::Arc<trellis::daemon::registry::CheckoutRuntime>,
    ReadGate,
) {
    let first_batch = ReadGate::default();
    let second_batch = ReadGate::default();
    first_batch.open();
    second_batch.open();
    let factory = std::sync::Arc::new(McpFillEmbedderFactory {
        before_load: None,
        first_batch,
        second_batch,
        loads: Default::default(),
        batches: Default::default(),
        queries: Default::default(),
    });
    let (fixture, service, fill) = SearchMcpFixture::with_search(
        &[("a.js", "function orchard() {}\nfunction unrelated() {}\n")],
        |roots| {
            std::sync::Arc::new(
                trellis::daemon::search::SearchService::with_embedder_for_tests(
                    roots.clone(),
                    factory.clone(),
                )
                .unwrap(),
            )
        },
        true,
    )
    .await;
    fixture.seed_vectors(&service);
    let build = ReadGate::default();
    fixture
        .head()
        .await
        .set_before_build_hook_for_tests(build.hook());
    let runtime = fixture
        .registry
        .lock()
        .await
        .runtime(&fixture.identity.root_key)
        .unwrap();
    fs::write(
        fixture.identity.root.join("a.js"),
        "function orchard() {}\nfunction unrelated() {}\nfunction orchardnew() {}\n",
    )
    .unwrap();
    fixture.startup.open();
    let waiter = build.clone();
    tokio::task::spawn_blocking(move || waiter.await_held(1))
        .await
        .unwrap();
    (fixture, service, fill.unwrap(), runtime, build)
}

fn describe_search_index(
    client: &mut std::os::unix::net::UnixStream,
    reader: &mut BufReader<std::os::unix::net::UnixStream>,
    id: u64,
) -> (Value, Value) {
    writeln!(
        client,
        "{}",
        call(false, json!(id), "trellis_explore", workspace_arguments())
    )
    .unwrap();
    let describe = next_reply(reader);
    (
        described_search(&describe),
        describe["result"]["structuredContent"]["basis"].clone(),
    )
}

/// #806: while the owner has no matrix for the admitted head, describe and CLI
/// status count the head's cached vectors once, not on every call. A cache
/// write is the owner's signal that the count may have changed: the next call
/// measures again and reports the new count.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_describe_counts_pending_head_cache_once_per_cache_write() {
    let (fixture, service, fill, runtime, build) = held_building_head().await;
    let _release_on_failure = McpFillRelease([build.clone(), ReadGate::default()]);
    let (mut client, mut reader, session) =
        socket_session(&fixture.identity, &fixture.registry, 211, None);
    let building = json!({
        "backend":"cpu","unavailableReason":null,
        "state":"building","declarations":3,"embedded":2
    });
    let mut pin = None;
    for id in 1..=3 {
        let (index, basis) = describe_search_index(&mut client, &mut reader, id);
        assert_eq!(index, building, "describe {id}");
        pin.get_or_insert(basis);
    }
    let status_runtime = runtime.clone();
    let status = tokio::task::spawn_blocking(move || status_runtime.cli_status().unwrap())
        .await
        .unwrap();
    assert_eq!(status["searchIndex"], building, "{status}");
    assert_eq!(runtime.search_coverage_scans_for_tests(), 1);
    // Cache the new head's third card while the owner is still held.
    let basis = pin.unwrap();
    let pin = trellis::model::IndexPin {
        index_generation: basis["indexGeneration"].as_str().unwrap().parse().unwrap(),
        index_revision: basis["indexRevision"].as_u64().unwrap(),
    };
    fixture.seed_vectors_at(&service, pin);
    let (index, _) = describe_search_index(&mut client, &mut reader, 4);
    assert_eq!(
        index,
        json!({
            "backend":"cpu","unavailableReason":null,
            "state":"building","declarations":3,"embedded":3
        })
    );
    let (again, _) = describe_search_index(&mut client, &mut reader, 5);
    assert_eq!(again, index);
    assert_eq!(runtime.search_coverage_scans_for_tests(), 2);
    build.open();
    let waiter = fill.clone();
    tokio::task::spawn_blocking(move || waiter.wait_until_idle_for_tests())
        .await
        .unwrap();
    let (index, _) = describe_search_index(&mut client, &mut reader, 6);
    assert_eq!(
        index,
        json!({
            "backend":"cpu","unavailableReason":null,
            "state":"complete","declarations":3,"embedded":3
        })
    );
    assert_eq!(runtime.search_coverage_scans_for_tests(), 2);
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
}

/// #942: describe and search report one head state through an evicted
/// matrix's reload. Describe, like search, rearms the evicted head, so the
/// first describe already reports `building` with the cached count; unlike
/// search, describe is not use and never moves the idle timer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_describe_rearms_evicted_head_like_search_without_extending_residency() {
    let start = std::time::Instant::now();
    let clock = std::sync::Arc::new(std::sync::Mutex::new(start));
    let service_clock = clock.clone();
    let (fixture, service, fill) = SearchMcpFixture::with_search(
        &[("a.js", "function orchard() {}\nfunction unrelated() {}\n")],
        |roots| {
            let mut service = trellis::daemon::search::SearchService::with_embedder_for_tests(
                roots.clone(),
                std::sync::Arc::new(McpSearchEmbedderFactory::default()),
            )
            .unwrap();
            service.set_model_clock_for_tests(std::sync::Arc::new(move || {
                *service_clock.lock().unwrap()
            }));
            std::sync::Arc::new(service)
        },
        true,
    )
    .await;
    fixture.seed_vectors(&service);
    fixture.prewarm().await;
    let fill = fill.unwrap();
    let waiter = fill.clone();
    tokio::task::spawn_blocking(move || waiter.wait_until_idle_for_tests())
        .await
        .unwrap();
    let head = fixture.head().await;
    assert_eq!(head.last_used_for_tests(), Some(start));
    // Hold the owner before it rebuilds, so every sample below sees it working.
    let build = ReadGate::default();
    let _release_on_failure = McpFillRelease([build.clone(), ReadGate::default()]);
    head.set_before_build_hook_for_tests(build.hook());
    // The matrix is evicted; both head vectors stay cached.
    head.clear_for_tests();
    let reload = start + std::time::Duration::from_secs(100);
    *clock.lock().unwrap() = reload;
    let (mut client, mut reader, session) =
        socket_session(&fixture.identity, &fixture.registry, 211, None);
    let building = json!({
        "backend":"cpu","unavailableReason":null,
        "state":"building","declarations":2,"embedded":2
    });
    // Describe before any search rearms the head and reports the cached count.
    let (described, _) = describe_search_index(&mut client, &mut reader, 1);
    assert_eq!(described, building, "describe before search");
    let held = build.clone();
    tokio::task::spawn_blocking(move || held.await_held(1))
        .await
        .unwrap();
    assert_eq!(
        head.last_used_for_tests(),
        Some(start),
        "describe counted as query use"
    );
    let search = |client: &mut std::os::unix::net::UnixStream,
                  reader: &mut BufReader<std::os::unix::net::UnixStream>,
                  id| {
        let reply = search_socket_ask(
            client,
            reader,
            false,
            id,
            json!({"schemaVersion":1,"query":"orchard","limit":50}),
        );
        tool(&reply, None, true);
        let index = reply["result"]["structuredContent"]["data"]["searchIndex"].clone();
        json!({
            "backend":"cpu","unavailableReason":index["unavailableReason"],
            "state":index["state"],"declarations":index["declarations"],
            "embedded":index["embedded"]
        })
    };
    assert_eq!(search(&mut client, &mut reader, 2), building, "search");
    let (described, _) = describe_search_index(&mut client, &mut reader, 3);
    assert_eq!(described, building, "describe after search");
    build.open();
    let waiter = fill.clone();
    tokio::task::spawn_blocking(move || waiter.wait_until_idle_for_tests())
        .await
        .unwrap();
    // Publication restarts the idle timer.
    assert_eq!(head.last_used_for_tests(), Some(reload));
    *clock.lock().unwrap() = reload + std::time::Duration::from_secs(300);
    let complete = json!({
        "backend":"cpu","unavailableReason":null,
        "state":"complete","declarations":2,"embedded":2
    });
    let (described, _) = describe_search_index(&mut client, &mut reader, 4);
    assert_eq!(described, complete, "describe after reload");
    assert_eq!(
        head.last_used_for_tests(),
        Some(reload),
        "describe extended residency"
    );
    assert_eq!(
        search(&mut client, &mut reader, 5),
        complete,
        "search after reload"
    );
    // A search is query use.
    assert_eq!(
        head.last_used_for_tests(),
        Some(reload + std::time::Duration::from_secs(300))
    );
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
}

/// #806: the remembered coverage belongs to one admitted head. When the head
/// advances while the owner is still held, describe counts the new head
/// (declarations and cached vectors) instead of reusing the old count.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_describe_pending_coverage_follows_an_advanced_head() {
    let (fixture, _service, fill, runtime, build) = held_building_head().await;
    let _release_on_failure = McpFillRelease([build.clone(), ReadGate::default()]);
    let (mut client, mut reader, session) =
        socket_session(&fixture.identity, &fixture.registry, 211, None);
    let (index, first) = describe_search_index(&mut client, &mut reader, 1);
    assert_eq!(
        index,
        json!({
            "backend":"cpu","unavailableReason":null,
            "state":"building","declarations":3,"embedded":2
        })
    );
    assert_eq!(runtime.search_coverage_scans_for_tests(), 1);
    fs::write(
        fixture.identity.root.join("a.js"),
        "function orchard() {}\nfunction unrelated() {}\nfunction orchardnew() {}\n\
         function orchardlater() {}\n",
    )
    .unwrap();
    let indexing = runtime.clone();
    let root = fixture.identity.root.clone();
    tokio::task::spawn_blocking(move || {
        indexing.cli_index(&trellis::indexer::IndexOptions::new(root))
    })
    .await
    .unwrap()
    .unwrap();
    let advanced = json!({
        "backend":"cpu","unavailableReason":null,
        "state":"building","declarations":4,"embedded":2
    });
    for id in 2..=3 {
        let (index, basis) = describe_search_index(&mut client, &mut reader, id);
        assert!(
            basis["indexRevision"].as_u64().unwrap() > first["indexRevision"].as_u64().unwrap(),
            "{basis}"
        );
        assert_eq!(index, advanced, "describe {id}");
    }
    assert_eq!(runtime.search_coverage_scans_for_tests(), 2);
    // The publishing worker step hints the owner as it ends: wait for that
    // step, so the owner has the newer head queued before it is released.
    let scheduler = runtime.browser_scheduler().unwrap();
    tokio::task::spawn_blocking(move || drop(scheduler.hold_worker_for_tests()))
        .await
        .unwrap();
    build.open();
    let waiter = fill.clone();
    tokio::task::spawn_blocking(move || waiter.wait_until_idle_for_tests())
        .await
        .unwrap();
    let (index, _) = describe_search_index(&mut client, &mut reader, 4);
    assert_eq!(
        index,
        json!({
            "backend":"cpu","unavailableReason":null,
            "state":"complete","declarations":4,"embedded":4
        })
    );
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
}

/// #777 owner ruling (2026-11-07): describe and CLI status never fail on the
/// optional vector cache. With the owner pending and the cache unreadable,
/// both report building with a null count and a typed diagnostic, while
/// search keeps its typed store_unavailable failure.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_describe_and_status_report_building_without_count_when_cache_unreadable() {
    let first_batch = ReadGate::default();
    let second_batch = ReadGate::default();
    first_batch.open();
    second_batch.open();
    let factory = std::sync::Arc::new(McpFillEmbedderFactory {
        before_load: None,
        first_batch,
        second_batch,
        loads: Default::default(),
        batches: Default::default(),
        queries: Default::default(),
    });
    let (fixture, service, fill) = SearchMcpFixture::with_search(
        &[("a.js", "function orchard() {}\nfunction unrelated() {}\n")],
        |roots| {
            std::sync::Arc::new(
                trellis::daemon::search::SearchService::with_embedder_for_tests(
                    roots.clone(),
                    factory.clone(),
                )
                .unwrap(),
            )
        },
        true,
    )
    .await;
    fixture.seed_vectors(&service);
    let fill = fill.unwrap();
    let build = ReadGate::default();
    let _release_on_failure = McpFillRelease([build.clone(), ReadGate::default()]);
    fixture
        .head()
        .await
        .set_before_build_hook_for_tests(build.hook());
    let runtime = fixture
        .registry
        .lock()
        .await
        .runtime(&fixture.identity.root_key)
        .unwrap();
    fs::write(
        fixture.identity.root.join("a.js"),
        "function orchard() {}\nfunction unrelated() {}\nfunction orchardnew() {}\n",
    )
    .unwrap();
    fixture.startup.open();
    let waiter = build.clone();
    tokio::task::spawn_blocking(move || waiter.await_held(1))
        .await
        .unwrap();
    // Make the cache path unreadable while the owner is paused. Rename the
    // live file instead of reopening it, so no separate descriptor is closed
    // beneath the owner's SQLite connection.
    let moved = fixture.vectors.with_extension("db.moved");
    fs::rename(&fixture.vectors, &moved).unwrap();
    fs::create_dir(&fixture.vectors).unwrap();
    let (mut client, mut reader, session) =
        socket_session(&fixture.identity, &fixture.registry, 211, None);
    let mut pairs = Vec::new();
    writeln!(
        client,
        "{}",
        call(false, json!(1), "trellis_explore", workspace_arguments())
    )
    .unwrap();
    let describe = next_reply(&mut reader);
    let expected = json!({
        "backend":"cpu","unavailableReason":null,
        "state":"building","declarations":3,"embedded":null,
        "cacheDiagnostic":"vector_cache_unavailable"
    });
    assert_eq!(described_search(&describe), expected, "{describe}");
    pairs.push(json!({"name":"trellis_explore",
        "structuredContent":describe["result"]["structuredContent"]}));
    let status_runtime = runtime.clone();
    let status = tokio::task::spawn_blocking(move || status_runtime.cli_status().unwrap())
        .await
        .unwrap();
    assert_eq!(status["searchIndex"], expected, "{status}");
    let failed = search_socket_ask(
        &mut client,
        &mut reader,
        false,
        2,
        json!({"schemaVersion":1,"query":"orchard","limit":50}),
    );
    tool(&failed, Some("store_unavailable"), true);
    // Restore the cache and let the owner finish: nothing was invalidated.
    fs::remove_dir(&fixture.vectors).unwrap();
    fs::rename(&moved, &fixture.vectors).unwrap();
    build.open();
    let waiter = fill.clone();
    tokio::task::spawn_blocking(move || waiter.wait_until_idle_for_tests())
        .await
        .unwrap();
    let status = tokio::task::spawn_blocking(move || runtime.cli_status().unwrap())
        .await
        .unwrap();
    assert_eq!(
        status["searchIndex"],
        json!({
            "backend":"cpu","unavailableReason":null,
            "state":"complete","declarations":3,"embedded":3
        })
    );
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
    validate_structured_content(&pairs);
}

/// #781 review finding 1: a memory decline of the old head must not hide a
/// smaller successor the owner admits. Decline a two-card head, publish a
/// one-card successor, pause the owner before its build, and require
/// `building` on search, describe and CLI status.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_search_smaller_successor_after_memory_decline_reports_building() {
    use trellis::daemon::registry::CheckoutRegistry;
    use trellis::store::topology::{TopologyRoots, WorkspaceIdentity};
    let temp = tempfile::tempdir().unwrap();
    let root = checkout(temp.path());
    fs::write(
        root.join("a.js"),
        "function orchard() {}\nfunction unrelated() {}\n",
    )
    .unwrap();
    let identity = WorkspaceIdentity::discover(Some(&root), &root)
        .unwrap()
        .attach_marker()
        .unwrap();
    let topology =
        TopologyRoots::isolated_for_tests(temp.path().join("cache"), temp.path().join("data"));
    let service = std::sync::Arc::new(
        trellis::daemon::search::SearchService::with_embedder_for_tests(
            topology.clone(),
            std::sync::Arc::new(McpSearchEmbedderFactory::default()),
        )
        .unwrap(),
    );
    // A cap that admits a one-card head alone but declines a two-card head.
    let one = trellis::daemon::search_head::full_admission_bytes_for_tests(1);
    let two = trellis::daemon::search_head::full_admission_bytes_for_tests(2);
    assert!(one < two);
    let fill = trellis::daemon::search_fill::SearchFill::start_with_limit_for_tests(
        service.clone(),
        one + (two - one) / 2,
    )
    .unwrap();
    let mut registry = CheckoutRegistry::with_roots(topology);
    registry.set_search_service(service.clone());
    registry.set_search_fill(fill.clone());
    registry.attach_launch(211, &identity).unwrap();
    let runtime = registry.activate(&identity.root_key).unwrap();
    tokio::time::timeout(trellis::testing::HANG_BACKSTOP, async {
        loop {
            if let Ok((response, catching_up)) = runtime.evidence_response()
                && response.finish(()).is_ok()
                && !catching_up
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("startup reconciliation did not finish");
    let identity = WorkspaceIdentity::discover(Some(&root), &root)
        .unwrap()
        .attach_marker()
        .unwrap();
    let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
    let scheduler = runtime.browser_scheduler().unwrap();
    let head = scheduler.search_head_slot_for_tests().unwrap();
    // Settle the owner's attempt on the two-card head: it is declined.
    let waiter = head.clone();
    tokio::task::spawn_blocking(move || {
        let budget = trellis::search_embed::QueryBudget::new(
            std::time::Instant::now() + trellis::testing::HANG_BACKSTOP,
            std::sync::Arc::new(std::time::Instant::now),
        );
        waiter.request();
        waiter
            .wait_latest(&std::sync::atomic::AtomicBool::new(false), &budget)
            .unwrap();
    })
    .await
    .unwrap();
    let waiter = fill.clone();
    tokio::task::spawn_blocking(move || waiter.wait_until_idle_for_tests())
        .await
        .unwrap();
    assert_eq!(fill.matrix_storage_bytes(), 0);
    let status_runtime = runtime.clone();
    let declined = tokio::task::spawn_blocking(move || status_runtime.cli_status().unwrap())
        .await
        .unwrap();
    assert_eq!(
        declined["searchIndex"],
        json!({
            "backend":"cpu","unavailableReason":"matrix_not_resident",
            "state":"unavailable","declarations":2,"embedded":0
        }),
        "{declined}"
    );
    let build = ReadGate::default();
    let _release_on_failure = McpFillRelease([build.clone(), ReadGate::default()]);
    head.set_before_build_hook_for_tests(build.hook());
    fs::write(root.join("a.js"), "function orchard() {}\n").unwrap();
    let event = notify::Event::new(notify::EventKind::Modify(notify::event::ModifyKind::Data(
        notify::event::DataChange::Content,
    )))
    .add_path(root.join("a.js"));
    assert!(scheduler.submit_watch_event_for_tests(Ok(event)));
    // The owner admitted the smaller successor and holds before its build.
    let waiter = build.clone();
    tokio::task::spawn_blocking(move || waiter.await_held(1))
        .await
        .unwrap();
    let expected = json!({
        "backend":"cpu","unavailableReason":null,
        "state":"building","declarations":1,"embedded":0
    });
    let status_runtime = runtime.clone();
    let status = tokio::task::spawn_blocking(move || status_runtime.cli_status().unwrap())
        .await
        .unwrap();
    assert_eq!(status["searchIndex"], expected, "{status}");
    let (mut client, mut reader, session) = socket_session(&identity, &registry, 211, None);
    let mut pairs = Vec::new();
    writeln!(
        client,
        "{}",
        call(false, json!(1), "trellis_explore", workspace_arguments())
    )
    .unwrap();
    let describe = next_reply(&mut reader);
    assert_eq!(described_search(&describe), expected, "{describe}");
    pairs.push(json!({"name":"trellis_explore",
        "structuredContent":describe["result"]["structuredContent"]}));
    let reply = search_socket_ask(
        &mut client,
        &mut reader,
        false,
        2,
        json!({"schemaVersion":1,"query":"orchard"}),
    );
    tool(&reply, None, true);
    assert_eq!(
        reply["result"]["structuredContent"]["data"]["searchIndex"],
        json!({
            "state":"building","declarations":1,"embedded":0,"lexical":"complete","unavailableReason":null
        }),
        "{reply}"
    );
    pairs.push(search_schema_pair(&reply));
    build.open();
    let waiter = fill.clone();
    tokio::task::spawn_blocking(move || waiter.wait_until_idle_for_tests())
        .await
        .unwrap();
    let status = tokio::task::spawn_blocking(move || runtime.cli_status().unwrap())
        .await
        .unwrap();
    assert_eq!(
        status["searchIndex"],
        json!({
            "backend":"cpu","unavailableReason":null,
            "state":"complete","declarations":1,"embedded":1
        })
    );
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
    validate_structured_content(&pairs);
}

/// #781 review finding 3: the optional pending-head hash scan honors the
/// 3,000ms vector cutoff. With the owner pending and the frozen MCP clock
/// past the cutoff (before the request deadline), search returns the
/// complete lexical answer with `vector_budget_exceeded` without starting
/// the scan.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_search_pending_head_count_stops_at_the_vector_cutoff() {
    let factory = std::sync::Arc::new(McpSearchEmbedderFactory::default());
    let (fixture, service, fill) = SearchMcpFixture::with_search(
        &[("a.js", "function orchard() {}\nfunction unrelated() {}\n")],
        |roots| {
            std::sync::Arc::new(
                trellis::daemon::search::SearchService::with_embedder_for_tests(
                    roots.clone(),
                    factory.clone(),
                )
                .unwrap(),
            )
        },
        true,
    )
    .await;
    fixture.seed_vectors(&service);
    let fill = fill.unwrap();
    let build = ReadGate::default();
    let admitted = ReadGate::default();
    let _release_on_failure = McpFillRelease([build.clone(), admitted.clone()]);
    fixture
        .head()
        .await
        .set_before_build_hook_for_tests(build.hook());
    let runtime = fixture
        .registry
        .lock()
        .await
        .runtime(&fixture.identity.root_key)
        .unwrap();
    fs::write(
        fixture.identity.root.join("a.js"),
        "function orchard() {}\nfunction unrelated() {}\nfunction orchardnew() {}\n",
    )
    .unwrap();
    fixture.startup.open();
    let waiter = build.clone();
    tokio::task::spawn_blocking(move || waiter.await_held(1))
        .await
        .unwrap();
    runtime.set_mcp_admitted_gate_for_tests(admitted.hook());
    // Paused, so the 1.5 s left after the cutoff cannot pass in real time (#197).
    let (mut client, mut reader, session) = hooked_session(
        &fixture.identity,
        &fixture.registry,
        211,
        None,
        paused_clock_hooks(&runtime),
    );
    writeln!(
        client,
        "{}",
        call(
            false,
            json!(1),
            "trellis_search",
            json!({"schemaVersion":1,"match":"meaning","query":"orchard","limit":50})
        )
    )
    .unwrap();
    let waiter = admitted.clone();
    tokio::task::spawn_blocking(move || waiter.await_held(1))
        .await
        .unwrap();
    // Past the 3,000ms vector cutoff, inside the 5,000ms request deadline.
    runtime.advance_mcp_clock_for_tests(Duration::from_millis(3500));
    let scans = runtime.search_hash_scans_for_tests();
    admitted.open();
    let reply = next_reply(&mut reader);
    tool(&reply, None, true);
    let envelope = &reply["result"]["structuredContent"];
    assert_eq!(
        envelope["data"]["searchIndex"],
        json!({
            "state":"unavailable","declarations":3,"embedded":0,"lexical":"complete",
            "unavailableReason":"vector_budget_exceeded"
        }),
        "{reply}"
    );
    assert_eq!(envelope["data"]["hits"].as_array().unwrap().len(), 1);
    assert_eq!(envelope["data"]["hits"][0]["matchedBy"], json!(["lexical"]));
    assert_eq!(
        runtime.search_hash_scans_for_tests(),
        scans,
        "optional hash scan ran past the vector cutoff"
    );
    build.open();
    let waiter = fill.clone();
    tokio::task::spawn_blocking(move || waiter.wait_until_idle_for_tests())
        .await
        .unwrap();
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
    validate_structured_content(&[search_schema_pair(&reply)]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_search_cancelled_or_disconnected_cold_query_does_not_withdraw_owner() {
    let source: String = (0..17)
        .map(|index| format!("function orchard{index:02}() {{}}\n"))
        .collect();
    let mut schema_pairs = Vec::new();
    for disconnect in [false, true] {
        let before_load = ReadGate::default();
        let admitted = ReadGate::default();
        let _release_on_failure = McpFillRelease([before_load.clone(), admitted.clone()]);
        let first_batch = ReadGate::default();
        let second_batch = ReadGate::default();
        first_batch.open();
        second_batch.open();
        let factory = std::sync::Arc::new(McpFillEmbedderFactory {
            before_load: Some(before_load.clone()),
            first_batch,
            second_batch,
            loads: Default::default(),
            batches: Default::default(),
            queries: Default::default(),
        });
        let (fixture, _service, fill) = SearchMcpFixture::with_search(
            &[("a.js", &source)],
            |roots| {
                std::sync::Arc::new(
                    trellis::daemon::search::SearchService::with_embedder_for_tests(
                        roots.clone(),
                        factory.clone(),
                    )
                    .unwrap(),
                )
            },
            true,
        )
        .await;
        fixture.startup.open();
        let waiter = before_load.clone();
        tokio::task::spawn_blocking(move || waiter.await_held(1))
            .await
            .unwrap();
        let runtime = fixture
            .registry
            .lock()
            .await
            .runtime(&fixture.identity.root_key)
            .unwrap();
        runtime.set_mcp_admitted_gate_for_tests(admitted.hook());
        let (finished_tx, finished) = mpsc::sync_channel(1);
        let hooks = trellis::mcp::TransportHooksForTests {
            worker_done: Some(std::sync::Arc::new(move || {
                finished_tx.send(()).unwrap();
            })),
            ..Default::default()
        };
        let (mut client, mut reader, session) =
            hooked_session(&fixture.identity, &fixture.registry, 211, None, hooks);
        writeln!(
            client,
            "{}",
            call(
                false,
                json!(1),
                "trellis_search",
                json!({"schemaVersion":1,"match":"meaning","query":"orchard","limit":50})
            )
        )
        .unwrap();
        let waiter = admitted.clone();
        tokio::task::spawn_blocking(move || waiter.await_held(1))
            .await
            .unwrap();
        assert_eq!(
            factory.queries.load(std::sync::atomic::Ordering::Acquire),
            0
        );
        if !disconnect {
            writeln!(client, "{}", cancel_frame(1)).unwrap();
            writeln!(client, "{}", modern(json!(2), "tools/list", json!({}))).unwrap();
            assert_eq!(next_reply(&mut reader)["id"], 2);
        }
        client.shutdown(std::net::Shutdown::Write).unwrap();
        // EOF handling closes the transport even with the admitted read held.
        // Only then may that worker resume; it cannot race EOF into a reply.
        session.join().unwrap().unwrap();
        admitted.open();
        finished
            .recv_timeout(trellis::testing::HANG_BACKSTOP)
            .unwrap();
        assert!(
            reader.read_line(&mut String::new()).unwrap() == 0,
            "cancelled or disconnected cold query emitted evidence"
        );
        drop(reader);
        drop(client);
        // The transport has finished while the owner is still at its load
        // gate. Only releasing that independent gate permits document fill.
        before_load.open();
        let fill = fill.unwrap();
        let waiter = fill.clone();
        tokio::task::spawn_blocking(move || waiter.wait_until_idle_for_tests())
            .await
            .unwrap();
        assert!(fill.matrix_storage_bytes() > 0);
        assert_eq!(
            factory.queries.load(std::sync::atomic::Ordering::Acquire),
            0
        );
        let (mut client, mut reader, session) =
            socket_session(&fixture.identity, &fixture.registry, 211, None);
        let warm = search_socket_ask(
            &mut client,
            &mut reader,
            false,
            3,
            json!({"schemaVersion":1,"query":"rainfall","limit":50}),
        );
        tool(&warm, None, true);
        let envelope = &warm["result"]["structuredContent"];
        assert_eq!(envelope["data"]["searchIndex"]["state"], "complete");
        let hits = envelope["data"]["hits"].as_array().unwrap();
        assert_eq!(hits.len(), 17);
        assert_eq!(hits[0]["name"], "orchard16");
        assert!(hits.iter().all(|hit| hit["matchedBy"] == json!(["vector"])));
        assert_eq!(
            factory.queries.load(std::sync::atomic::Ordering::Acquire),
            1
        );
        assert_eq!(*factory.batches.lock().unwrap(), [16, 1]);
        schema_pairs.push(search_schema_pair(&warm));
        drop(reader);
        drop(client);
        session.join().unwrap().unwrap();
    }
    validate_structured_content(&schema_pairs);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_search_residency_lost_before_rank_stays_lexical_at_admitted_pin() {
    let (fixture, service, fill) = SearchMcpFixture::with_search(
        &[("a.js", "function orchard() {}\nfunction unrelated() {}\n")],
        |roots| {
            std::sync::Arc::new(
                trellis::daemon::search::SearchService::with_embedder_for_tests(
                    roots.clone(),
                    std::sync::Arc::new(McpSearchEmbedderFactory::default()),
                )
                .unwrap(),
            )
        },
        true,
    )
    .await;
    fixture.seed_vectors(&service);
    fixture.prewarm().await;
    let waiter = fill.unwrap();
    tokio::task::spawn_blocking(move || waiter.wait_until_idle_for_tests())
        .await
        .unwrap();
    let head = fixture.head().await;
    let weak = std::sync::Arc::downgrade(&head);
    let cleared = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let hook_cleared = cleared.clone();
    head.set_before_rank_hook_for_tests(std::sync::Arc::new(move || {
        // Query embedding and exact declarations lookup have succeeded. Clear
        // only the matrix, preserving cached vectors to catch stream bypasses.
        weak.upgrade().unwrap().clear_for_tests();
        hook_cleared.store(true, std::sync::atomic::Ordering::Release);
    }));
    let (mut client, mut reader, session) =
        socket_session(&fixture.identity, &fixture.registry, 211, None);
    let reply = search_socket_ask(
        &mut client,
        &mut reader,
        false,
        1,
        json!({"schemaVersion":1,"query":"orchard","limit":50,
            "expectedBasis":SearchMcpFixture::basis(fixture.current)}),
    );
    tool(&reply, None, true);
    assert!(cleared.load(std::sync::atomic::Ordering::Acquire));
    let envelope = &reply["result"]["structuredContent"];
    assert_eq!(
        envelope["evidenceBasis"],
        SearchMcpFixture::basis(fixture.current)
    );
    // Nothing is resident and the owner has no work for this head.
    assert_eq!(
        envelope["data"]["searchIndex"],
        json!({
            "state":"unavailable","declarations":2,"embedded":0,"lexical":"complete",
            "unavailableReason":"matrix_not_resident"
        })
    );
    let hits = envelope["data"]["hits"].as_array().unwrap();
    assert_eq!(
        hits.len(),
        1,
        "persisted unrelated vectors bypassed residency"
    );
    assert_eq!(hits[0]["name"], "orchard");
    assert_eq!(hits[0]["matchedBy"], json!(["lexical"]));
    assert_eq!(envelope["partial"], false);
    assert_eq!(envelope["truncated"], false);
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
    validate_structured_content(&[search_schema_pair(&reply)]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_search_oversized_head_stays_lexical_without_query_embedding() {
    let first_batch = ReadGate::default();
    let second_batch = ReadGate::default();
    first_batch.open();
    second_batch.open();
    let factory = std::sync::Arc::new(McpFillEmbedderFactory {
        before_load: None,
        first_batch,
        second_batch,
        loads: Default::default(),
        batches: Default::default(),
        queries: Default::default(),
    });
    let (fixture, _service, fill) = SearchMcpFixture::with_optional_search_limit(
        &[("a.js", "function orchard() {}\nfunction unrelated() {}\n")],
        false,
        |roots| {
            Some(std::sync::Arc::new(
                trellis::daemon::search::SearchService::with_embedder_for_tests(
                    roots.clone(),
                    factory.clone(),
                )
                .unwrap(),
            ))
        },
        true,
        Some(1),
    )
    .await;
    fixture.prewarm().await;
    let fill = fill.unwrap();
    let waiter = fill.clone();
    tokio::task::spawn_blocking(move || waiter.wait_until_idle_for_tests())
        .await
        .unwrap();
    assert_eq!(fill.matrix_storage_bytes(), 0);
    assert!(factory.batches.lock().unwrap().is_empty());
    let (mut client, mut reader, session) =
        socket_session(&fixture.identity, &fixture.registry, 211, None);
    let mut schema_pairs = Vec::new();
    for (id, query, count) in [(1, "orchard", 1), (2, "rainfall", 0)] {
        let reply = search_socket_ask(
            &mut client,
            &mut reader,
            false,
            id,
            json!({"schemaVersion":1,"query":query,"limit":50,
                "expectedBasis":SearchMcpFixture::basis(fixture.current)}),
        );
        tool(&reply, None, true);
        let envelope = &reply["result"]["structuredContent"];
        assert_eq!(
            envelope["evidenceBasis"],
            SearchMcpFixture::basis(fixture.current)
        );
        assert_eq!(
            envelope["data"]["searchIndex"],
            json!({
                "state":"unavailable","declarations":2,"embedded":0,"lexical":"complete",
                "unavailableReason":"matrix_not_resident"
            })
        );
        let hits = envelope["data"]["hits"].as_array().unwrap();
        assert_eq!(hits.len(), count);
        assert!(
            hits.iter()
                .all(|hit| hit["matchedBy"] == json!(["lexical"]))
        );
        assert_eq!(envelope["partial"], false);
        assert_eq!(envelope["truncated"], false);
        assert_eq!(
            factory.queries.load(std::sync::atomic::Ordering::Acquire),
            0
        );
        assert_eq!(fill.matrix_storage_bytes(), 0);
        schema_pairs.push(search_schema_pair(&reply));
    }
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
    validate_structured_content(&schema_pairs);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_search_cancelled_or_disconnected_query_does_not_withdraw_real_fill() {
    let source: String = (0..17)
        .map(|index| format!("function orchard{index:02}() {{}}\n"))
        .collect();
    let mut schema_pairs = Vec::new();
    for disconnect in [false, true] {
        let first_batch = ReadGate::default();
        let second_batch = ReadGate::default();
        let _release_on_failure = McpFillRelease([first_batch.clone(), second_batch.clone()]);
        let factory = std::sync::Arc::new(McpFillEmbedderFactory {
            before_load: None,
            first_batch: first_batch.clone(),
            second_batch: second_batch.clone(),
            loads: Default::default(),
            batches: Default::default(),
            queries: Default::default(),
        });
        let (fixture, service, fill) = SearchMcpFixture::with_search(
            &[("a.js", &source)],
            |roots| {
                std::sync::Arc::new(
                    trellis::daemon::search::SearchService::with_embedder_for_tests(
                        roots.clone(),
                        factory.clone(),
                    )
                    .unwrap(),
                )
            },
            true,
        )
        .await;
        fixture.startup.open();
        let waiter = first_batch.clone();
        tokio::task::spawn_blocking(move || waiter.await_held(1))
            .await
            .unwrap();
        let (mut client, mut reader, session) =
            socket_session(&fixture.identity, &fixture.registry, 211, None);
        writeln!(
            client,
            "{}",
            call(
                false,
                json!(1),
                "trellis_search",
                json!({"schemaVersion":1,"match":"meaning","query":"orchard","limit":50,
                    "expectedBasis":SearchMcpFixture::basis(fixture.current)})
            )
        )
        .unwrap();
        let waiter = service.clone();
        tokio::task::spawn_blocking(move || waiter.wait_for_queued_query_for_tests())
            .await
            .unwrap();
        if !disconnect {
            writeln!(client, "{}", cancel_frame(1)).unwrap();
            writeln!(client, "{}", modern(json!(2), "tools/list", json!({}))).unwrap();
            assert_eq!(next_reply(&mut reader)["id"], 2);
        }
        drop(reader);
        drop(client);
        // Transport completion proves cancellation/EOF has been handled while
        // document inference is still blocked. The checkout's owner must survive it.
        session.join().unwrap().unwrap();
        first_batch.open();
        let waiter = second_batch.clone();
        tokio::task::spawn_blocking(move || waiter.await_held(1))
            .await
            .unwrap();
        second_batch.open();
        let fill = fill.unwrap();
        let waiter = fill.clone();
        tokio::task::spawn_blocking(move || waiter.wait_until_idle_for_tests())
            .await
            .unwrap();
        assert!(fill.matrix_storage_bytes() > 0);
        let (mut client, mut reader, session) =
            socket_session(&fixture.identity, &fixture.registry, 211, None);
        let reply = search_socket_ask(
            &mut client,
            &mut reader,
            false,
            3,
            json!({"schemaVersion":1,"query":"rainfall","limit":50,
                "expectedBasis":SearchMcpFixture::basis(fixture.current)}),
        );
        tool(&reply, None, true);
        let envelope = &reply["result"]["structuredContent"];
        assert_eq!(
            envelope["evidenceBasis"],
            SearchMcpFixture::basis(fixture.current)
        );
        let status = &envelope["data"]["searchIndex"];
        assert_eq!(status["state"], "complete");
        assert_eq!(status["declarations"], 17);
        assert_eq!(status["embedded"], 17);
        let hits = envelope["data"]["hits"].as_array().unwrap();
        assert_eq!(hits.len(), 17);
        assert_eq!(hits[0]["name"], "orchard16");
        let names: std::collections::BTreeSet<_> = hits
            .iter()
            .map(|hit| hit["name"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(
            names,
            (0..17).map(|index| format!("orchard{index:02}")).collect()
        );
        for hit in hits {
            assert_eq!(hit["matchedBy"], json!(["vector"]));
        }
        assert_eq!(envelope["partial"], false);
        assert_eq!(factory.loads.load(std::sync::atomic::Ordering::Acquire), 1);
        assert_eq!(
            factory.queries.load(std::sync::atomic::Ordering::Acquire),
            1
        );
        assert_eq!(*factory.batches.lock().unwrap(), [16, 1]);
        schema_pairs.push(search_schema_pair(&reply));
        drop(reader);
        drop(client);
        session.join().unwrap().unwrap();
    }
    validate_structured_content(&schema_pairs);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_search_background_store_fault_survives_cold_unavailable_fallback() {
    let factory = std::sync::Arc::new(McpSearchEmbedderFactory::default());
    let (fixture, _service, fill) = SearchMcpFixture::with_search(
        &[("a.js", "function orchard() {}\n")],
        |roots| {
            std::sync::Arc::new(
                trellis::daemon::search::SearchService::with_embedder_for_tests(
                    roots.clone(),
                    factory.clone(),
                )
                .unwrap(),
            )
        },
        true,
    )
    .await;
    // No cache connection exists. A directory at the database path makes each
    // owner prepare fail, without corrupting a live SQLite file.
    fs::create_dir_all(&fixture.vectors).unwrap();
    let head = fixture.head().await;
    head.request();
    let waiter = fill.unwrap();
    tokio::task::spawn_blocking(move || waiter.wait_until_idle_for_tests())
        .await
        .unwrap();
    assert!(
        head.fault()
            .unwrap_err()
            .is::<trellis::search_vectors::StoreUnavailable>()
    );
    let (mut client, mut reader, session) =
        socket_session(&fixture.identity, &fixture.registry, 211, None);
    let reply = search_socket_ask(
        &mut client,
        &mut reader,
        false,
        1,
        json!({"schemaVersion":1,"query":"orchard",
            "expectedBasis":SearchMcpFixture::basis(fixture.current)}),
    );
    tool(&reply, Some("store_unavailable"), true);
    assert!(
        reply["result"]["structuredContent"].get("data").is_none(),
        "a known owner fault cannot become successful lexical-only evidence"
    );
    assert_eq!(factory.loads.load(std::sync::atomic::Ordering::Acquire), 0);
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
    validate_structured_content(&[search_schema_pair(&reply)]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_search_during_startup_defers_background_head_and_serves_valid_prior_head() {
    let factory = std::sync::Arc::new(McpSearchEmbedderFactory::default());
    let (fixture, _service, fill) = SearchMcpFixture::with_search(
        &[("a.js", "function orchard() {}\n")],
        |roots| {
            std::sync::Arc::new(
                trellis::daemon::search::SearchService::with_embedder_for_tests(
                    roots.clone(),
                    factory.clone(),
                )
                .unwrap(),
            )
        },
        true,
    )
    .await;
    let runtime = fixture
        .registry
        .lock()
        .await
        .runtime(&fixture.identity.root_key)
        .unwrap();
    let (mut client, mut reader, session) =
        socket_session(&fixture.identity, &fixture.registry, 211, None);
    writeln!(
        client,
        "{}",
        call(
            false,
            json!(1),
            "trellis_search",
            json!({"schemaVersion":1,"query":"orchard","match":"meaning",
                "expectedBasis":SearchMcpFixture::basis(fixture.current)})
        )
    )
    .unwrap();
    // The cold query must finish while H remains held. It cannot wait for
    // background preparation or create a query embedding job.
    let reply = next_reply(&mut reader);
    // Owner idle proves its request was independently deferred during H.
    let waiter = fill.unwrap();
    tokio::task::spawn_blocking(move || waiter.wait_until_idle_for_tests())
        .await
        .unwrap();
    let head = runtime
        .browser_scheduler()
        .unwrap()
        .search_head_slot_for_tests()
        .unwrap();
    head.fault().unwrap();
    assert_eq!(reply["id"], 1);
    tool(&reply, None, true);
    let envelope = &reply["result"]["structuredContent"];
    assert_eq!(
        envelope["evidenceBasis"],
        SearchMcpFixture::basis(fixture.current)
    );
    assert_eq!(envelope["catchingUp"], true);
    let hits = envelope["data"]["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(spelled_hit(&hits[0])["name"], "orchard");
    assert_eq!(hits[0]["matchedBy"], json!(["lexical"]));
    assert_eq!(envelope["partial"], false);
    assert_eq!(envelope["truncated"], false);
    assert_eq!(envelope["data"]["searchIndex"]["declarations"], 1);
    // The owner deferred this head until reconciliation finishes; that work
    // is still pending, so lexical-only search reports building (#777).
    assert_eq!(
        envelope["data"]["searchIndex"],
        json!({
            "state":"building","declarations":1,"embedded":0,"lexical":"complete","unavailableReason":null
        })
    );
    assert_eq!(factory.loads.load(std::sync::atomic::Ordering::Acquire), 0);
    // Do not release startup until the prior-head success and catchingUp flag
    // have been asserted. The fixture releases H only during teardown.
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
    validate_structured_content(&[search_schema_pair(&reply)]);
}

use crate::graph_fixtures;

/// #528 review: a malformed stored semantic enum is typed corruption, never healthy
/// availability. The store is reopened after the edit, as accidental corruption would be.
#[test]
fn malformed_semantic_freshness_or_state_fails_language_tiers() {
    fn index_db(dir: &Path) -> Option<PathBuf> {
        for entry in fs::read_dir(dir).ok()? {
            let path = entry.ok()?.path();
            if path.is_dir() {
                if let Some(found) = index_db(&path) {
                    return Some(found);
                }
            } else if path.file_name().is_some_and(|name| name == "index.db") {
                return Some(path);
            }
        }
        None
    }
    for corruption in [
        "UPDATE semantic_coverage_freshness SET freshness='garbage'",
        "UPDATE semantic_coverage SET state='garbage'",
    ] {
        let state = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let mut publisher = graph_fixtures::Publisher::open(state.path(), root.path());
        let mut spec = graph_fixtures::Spec::new(&[("src/lib.rs", "fn a(){b();} fn b(){}")]);
        spec.bindings = vec![graph_fixtures::bind("a", 0, "b")];
        publisher.publish(&spec);
        drop(publisher);
        // Healthy first: rust has fresh selected semantic evidence.
        let store = trellis::testing::retry_admission(|| {
            trellis::store::Store::open_for_tests(state.path(), root.path())
        });
        let tiers = store
            .evidence_response()
            .unwrap()
            .mcp_language_tiers()
            .unwrap();
        assert!(tiers[1].semantic(), "{tiers:?}");
        drop(store);
        let db = rusqlite::Connection::open(index_db(state.path()).unwrap()).unwrap();
        db.execute_batch(&format!(
            "PRAGMA ignore_check_constraints=ON; {corruption};"
        ))
        .unwrap();
        drop(db);
        let store = trellis::testing::retry_admission(|| {
            trellis::store::Store::open_for_tests(state.path(), root.path())
        });
        let error = store
            .evidence_response()
            .unwrap()
            .mcp_language_tiers()
            .unwrap_err();
        assert!(
            error.to_string().starts_with("store_unavailable:"),
            "{corruption}: {error:#}"
        );
    }
}

/// Owner ruling 2026-11-18 (#1119 follow-up): a document beyond a deterministic input bound
/// answers the non-retryable `input_bounds_exceeded`, naming the bound, and the same again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_lookup_document_beyond_an_input_bound_is_refused_alike_and_not_retryable() {
    let deep = format!(
        "struct Store;\nimpl Store {{ fn run() {{}} }}\nfn deep() {{ {}1{} }}\n",
        "(".repeat(128),
        ")".repeat(128)
    );
    let spec = graph_fixtures::Spec::syntax_only(&[("src/lib.rs", deep.as_str())]);
    let temp = tempfile::tempdir().unwrap();
    let root = checkout(temp.path());
    let identity = trellis::store::topology::WorkspaceIdentity::discover(Some(&root), &root)
        .unwrap()
        .attach_marker()
        .unwrap();
    let mut publisher = graph_fixtures::Publisher::open(temp.path(), &root);
    publisher
        .store
        .mcp_prepare_virgin_queue_for_tests()
        .unwrap();
    publisher.publish(&spec);
    drop(publisher);
    let topology = trellis::store::topology::TopologyRoots::isolated_for_tests(
        temp.path().join("cache"),
        temp.path().join("data"),
    );
    // Startup is held, so the published head is served as published.
    let (checkout, _release) =
        crate::explore_catalog::Checkout::held(temp, identity, topology).await;
    architecture_built_while_held(&checkout.registry, &checkout.identity).await;
    let mut session = checkout.session();
    let arguments = json!({"schemaVersion":1,"target":"src/lib.rs::Store::run"});
    let first = session.explore(arguments.clone());
    assert_eq!(first["error"]["code"], "input_bounds_exceeded", "{first}");
    let second = session.explore(arguments);
    assert_eq!(first["error"], second["error"]);
    assert_eq!(first["error"]["retryable"], false);
    let message = first["error"]["message"].as_str().unwrap();
    assert!(message.contains("128-level depth bound"), "{message}");
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// AC11 end to end (#683): TypeScript documents are first-class MCP citizens on a real index
/// of the mixed TypeScript/JavaScript fixture.
#[test]
fn typescript_documents_are_first_class() {
    let temp = tempfile::tempdir().unwrap();
    let root = checkout(temp.path());
    copy_tree(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/typescript-mixed"),
        &root,
    );
    let mut peer = Peer::start_with_args(Some(&root), &[]);
    ready_legacy(&mut peer);
    let home = peer._home.path().to_path_buf();
    let mut command = trellis::testing::owned(Command::new(env!("CARGO_BIN_EXE_trellis")));
    command
        .arg("index")
        .arg("--workspace")
        .arg(&root)
        .env("HOME", &home)
        .env("XDG_CACHE_HOME", home.join("cache"))
        .env("XDG_DATA_HOME", home.join("data"));
    let indexed = bounded_output(command);
    crate::child::assert_cli_success(&indexed, "index");
    let mut pairs = Vec::new();
    let mut next_id = 0;
    let mut ask = |peer: &mut Peer, name: &str, arguments: Value| {
        next_id += 1;
        let reply = ask_built(peer, call(true, json!(next_id), name, arguments));
        tool(&reply, None, false);
        let envelope = reply["result"]["structuredContent"].clone();
        pairs.push(json!({"name":name,"structuredContent":envelope}));
        envelope
    };
    let rows = |envelope: &Value, tag: &str| -> Vec<Value> {
        envelope["data"]["sections"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|section| {
                let default = &section["meta"]["defaults"]["type"];
                let rows = section["rows"].as_array().unwrap().iter();
                rows.filter(move |row| row.get("type").unwrap_or(default) == tag)
            })
            .map(|row| row["row"].clone())
            .collect()
    };
    let described = ask(&mut peer, "trellis_explore", workspace_arguments());
    let languages = rows(&described, "language");
    let typescript = languages
        .iter()
        .find(|row| row["language"] == "typescript")
        .expect("the TypeScript row");
    assert!(
        typescript["coverage"]["selected"].as_u64().unwrap() > 0,
        "{typescript}"
    );
    assert!(languages.iter().any(|row| row["language"] == "javascript"));

    // A name found in both languages, and a class only TypeScript has.
    let find = |envelope: &Value, name: &str| -> Value {
        envelope["data"]["hits"]
            .as_array()
            .unwrap()
            .iter()
            .find(|hit| spelled_hit(hit)["name"] == name)
            .unwrap_or_else(|| panic!("no {name}: {envelope}"))["target"]
            .clone()
    };
    let search = |query: &str| json!({"schemaVersion":1,"query":query,"match":"name"});
    let model = ask(&mut peer, "trellis_search", search("Model"));
    let model = find(&model, "Model");
    let declaration = ask(
        &mut peer,
        "trellis_explore",
        json!({"schemaVersion":1,"target":model,"aspects":["declaration"],"detail":"full"}),
    );
    let meta = &declaration["data"]["sections"][0]["meta"];
    assert!(meta.to_string().contains("\"typescript\""), "{declaration}");
    assert_eq!(
        rows(&declaration, "declaration")[0]["value"]["displayKey"],
        "src/app/model.ts#Model",
        "{declaration}"
    );
    let source = ask(
        &mut peer,
        "trellis_explore",
        json!({"schemaVersion":1,"target":"src/app/model.ts","kind":"file","aspects":["source"],
            "limit":4}),
    );
    assert!(
        rows(&source, "source_line").iter().any(|line| line["text"]
            .as_str()
            .unwrap()
            .contains("export interface Entity")),
        "{source}"
    );
    let references = ask(
        &mut peer,
        "trellis_explore",
        json!({"schemaVersion":1,"target":"src/app/bridge.ts","kind":"file",
            "aspects":["references"],"detail":"full","limit":50}),
    );
    assert!(
        rows(&references, "reference_module").iter().any(|row| {
            row["value"]["identity"]["language"] == "typescript"
                && row["value"]["identity"]["path"] == "src/app/bridge.ts"
        }),
        "{references}"
    );
    let bridge = ask(&mut peer, "trellis_search", search("bridge"));
    let bridge = find(&bridge, "bridge");
    let callees = ask(
        &mut peer,
        "trellis_explore",
        json!({"schemaVersion":1,"target":bridge,"aspects":["callees"],"detail":"full"}),
    );
    assert!(!rows(&callees, "outgoing_call").is_empty(), "{callees}");
    assert_eq!(
        callees["data"]["sections"][0]["meta"]["native"]["documents"][0]["document"]["path"],
        "src/app/bridge.ts"
    );
    validate_structured_content(&pairs);
    peer.assert_success("trellis mcp");
}
