//! Events for clients without MCP Events (#1463). A client's prompt hook runs
//! `trellis events pending --session <id>`, and the agent's next prompt carries what it printed:
//! short fixed sentences, each event once. These tests run the command the documented hook runs,
//! as the hook runs it (through `sh`, in the checkout, `|| true`), against a daemon under a test
//! HOME. The session ID is what the hook's `jq -r .session_id` reads from its input.
#![cfg(feature = "test-support")]
use serde_json::{Value, json};
use std::{
    path::Path,
    process::{Command, Output, Stdio},
};

use crate::producer_auto::{auto_records, edit_head, enable, wait_auto};
use crate::producer_run::{STUB, World, reply, stderr};
use crate::support;

/// The client session, as Claude Code's hook input names it.
const SESSION: &str = "5b0a5f9e-1d4c-4b8e-9e2a-7c3d1f0e2a6b";

/// The documented hook command, with the hook's `$(jq -r .session_id)` as `$SESSION_ID`.
const HOOK: &str =
    r#""$TRELLIS" events pending --session "$SESSION_ID" --workspace "$ROOT" 2>/dev/null || true"#;

/// Run the documented hook for `session` on `root`, with the environment the checkout's CLI
/// gets (its test HOME), from inside the checkout as a client runs hooks.
fn hook_in(home: &Path, root: &Path, session: &str) -> Output {
    let cli = support::cli(home);
    let mut sh = Command::new("/bin/sh");
    for (key, value) in cli.get_envs() {
        match value {
            Some(value) => sh.env(key, value),
            None => sh.env_remove(key),
        };
    }
    sh.current_dir(root)
        .env("TRELLIS", env!("CARGO_BIN_EXE_trellis"))
        .env("SESSION_ID", session)
        .env("ROOT", root)
        .args(["-c", HOOK])
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn hook(world: &World) -> Output {
    hook_in(&world.checkout.home, &world.checkout.root, SESSION)
}

/// A Git checkout (event subscriptions name only those) whose daemon re-runs automatically.
fn git_auto_world() -> World {
    let (name, value) = support::auto_intervals(50, 0, 200);
    World::with_git(
        &[],
        &[
            (trellis::testing::NATIVE_WATCHER_ENV, "on"),
            (name.as_str(), value.as_str()),
        ],
    )
}

/// The session's poll as the daemon answers it: whether every kind has been read since the
/// session registered. Nothing may be pending yet.
fn ready(world: &World) -> bool {
    let socket = trellis::daemon::SocketPaths::new(&support::data_dir(&world.checkout.home)).socket;
    let request = trellis::daemon::protocol::Request {
        id: 1,
        operation: "events_pending".into(),
        payload: json!({"session": SESSION, "workspace": world.checkout.root}),
    };
    let reply = trellis::daemon::client::call(&request, false, || {
        std::os::unix::net::UnixStream::connect(&socket)
    })
    .unwrap();
    let result = &reply.payload["result"];
    assert_eq!(result["events"], json!([]), "{}", reply.payload);
    result["ready"] == true
}

/// #1463 acceptance: through the documented prompt hook, an agent's next prompts see
/// `producer.attention_needed` and `evidence.fresh`, each once, with no MCP session at all.
#[test]
fn a_prompt_hook_carries_attention_and_fresh_evidence_without_mcp_events() {
    let world = git_auto_world();
    // The first prompt registers the session; nothing published before it is delivered.
    let first = hook(&world);
    assert!(first.status.success(), "{}", stderr(&first));
    assert!(first.stdout.is_empty(), "{:?}", first.stdout);
    trellis::testing::wait_until("the daemon read every kind for the session", || {
        ready(&world)
    });

    // Automatic re-runs enabled with no approval: the producer needs the owner's attention.
    enable(&world);
    edit_head(&world, 1);
    wait_auto(&world, "needsApproval");
    let attention = "need the owner's approval. Trellis starts no producer because of this; trellis producer status has the details.";
    let mut prompts = String::new();
    let prompt = |prompts: &mut String| {
        let output = hook(&world);
        assert!(output.status.success(), "{}", stderr(&output));
        prompts.push_str(&String::from_utf8(output.stdout).unwrap());
    };
    trellis::testing::wait_until("a prompt carried the attention event", || {
        prompt(&mut prompts);
        prompts.contains(attention)
    });
    // The owner's manual run imports, and the evidence is fresh at the head.
    world.emitting();
    let output = world.run(&[]);
    assert_eq!(reply(&output)["outcome"], "imported", "{}", stderr(&output));
    let fresh = "Trellis: JavaScript semantic evidence is fresh at index revision ";
    trellis::testing::wait_until("a prompt carried the fresh evidence", || {
        prompt(&mut prompts);
        prompts.contains(fresh)
    });
    let lines: Vec<&str> = prompts.lines().collect();
    assert_eq!(lines.len(), 2, "each event once: {prompts}");
    for line in &lines {
        assert!(line.len() <= 512, "{line}");
        assert!(line.starts_with("Trellis: "), "{line}");
        for repository in [world.checkout.root.to_str().unwrap(), STUB, "u00000"] {
            assert!(!line.contains(repository), "{line}");
        }
    }
    let quiet = hook(&world);
    assert!(
        quiet.status.success() && quiet.stdout.is_empty(),
        "delivered once"
    );
    // The hook started nothing: the one run is the owner's manual one.
    assert_eq!(world.run_ids().len(), 1);
    assert!(auto_records(&world).is_empty());
}

/// #1463: `--format json` prints the same items as a JSON array of `{name, timestamp,
/// message}`, and nothing at all when none are pending.
#[test]
fn json_format_prints_a_bounded_array() {
    let world = git_auto_world();
    let poll = || {
        let mut command = world.checkout.cli();
        let output = command
            .args(["events", "pending", "--format", "json", "--session", "json"])
            .arg("--workspace")
            .arg(&world.checkout.root)
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", stderr(&output));
        output.stdout
    };
    assert!(poll().is_empty(), "registration prints nothing");
    trellis::testing::wait_until("ready", || {
        let socket =
            trellis::daemon::SocketPaths::new(&support::data_dir(&world.checkout.home)).socket;
        let request = trellis::daemon::protocol::Request {
            id: 1,
            operation: "events_pending".into(),
            payload: json!({"session": "json", "workspace": world.checkout.root}),
        };
        trellis::daemon::client::call(&request, false, || {
            std::os::unix::net::UnixStream::connect(&socket)
        })
        .unwrap()
        .payload["result"]["ready"]
            == true
    });
    world.emitting();
    let output = world.run(&[]);
    assert_eq!(reply(&output)["outcome"], "imported", "{}", stderr(&output));
    let mut items = Vec::new();
    trellis::testing::wait_until("the fresh evidence", || {
        let out = poll();
        if !out.is_empty() {
            let array: Vec<Value> = serde_json::from_slice(&out).unwrap();
            items.extend(array);
        }
        !items.is_empty()
    });
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(items[0]["name"], "evidence.fresh");
    assert!(items[0]["timestamp"].as_str().unwrap().ends_with('Z'));
    let message = items[0]["message"].as_str().unwrap();
    assert!(message.starts_with("Trellis: JavaScript semantic evidence is fresh"));
    let mut keys: Vec<&str> = items[0]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, ["message", "name", "timestamp"]);
}

/// A fresh test HOME with no daemon, and a Git checkout.
fn no_daemon() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
    let temp = tempfile::Builder::new()
        .prefix("events-")
        .tempdir_in("/tmp")
        .unwrap();
    let home = temp.path().join("home");
    let root = temp.path().join("checkout");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(root.join(".git")).unwrap();
    let root = std::fs::canonicalize(root).unwrap();
    (temp, home, root)
}

fn pending(home: &Path, root: &Path, session: &str) -> Output {
    pending_with_tools(home, root, session, None)
}

fn pending_with_tools(home: &Path, root: &Path, session: &str, tools: Option<&str>) -> Output {
    let mut command = support::cli(home);
    command
        .args(["events", "pending", "--session", session, "--workspace"])
        .arg(root);
    if let Some(tools) = tools {
        command.args(["--tools", tools]);
    }
    command.output().unwrap()
}

#[test]
fn explore_profile_1775_events_pending_wire_and_delivery() {
    use trellis::daemon::{client, protocol};

    for tools in [
        None,
        Some("explore"),
        Some("preview"),
        Some("default"),
        Some("all"),
    ] {
        let (_temp, home, root) = no_daemon();
        let listener = std::os::unix::net::UnixListener::bind(daemon_socket(&home)).unwrap();
        let served = std::thread::spawn(move || {
            let mut stream = trellis::testing::accept_within_backstop(&listener);
            stream
                .set_read_timeout(Some(trellis::testing::HANG_BACKSTOP))
                .unwrap();
            let request: protocol::Request = protocol::read_frame(&mut stream).unwrap();
            protocol::write_frame(
                &mut stream,
                &protocol::Reply {
                    id: request.id,
                    payload: json!({"result":{"events":[{
                    "name":"evidence.fresh","timestamp":"t","message":"Trellis: fixture."
                }],"registered":false,"ready":true}}),
                },
            )
            .unwrap();
            request
        });
        let output = pending_with_tools(&home, &root, SESSION, tools);
        assert!(output.status.success(), "{}", stderr(&output));
        assert_eq!(output.stdout, b"Trellis: fixture.\n");
        let request = served.join().unwrap();
        assert_eq!(request.operation, "events_pending");
        let mut expected = json!({"session":SESSION,"workspace":root});
        if let Some(tools) = tools {
            expected["toolSet"] = json!(tools);
        }
        assert_eq!(request.payload, expected, "{tools:?}");
    }

    let world = git_auto_world();
    let socket = trellis::daemon::SocketPaths::new(&support::data_dir(&world.checkout.home)).socket;
    let raw = |payload| {
        client::call(
            &protocol::Request {
                id: 1,
                operation: "events_pending".into(),
                payload,
            },
            false,
            || std::os::unix::net::UnixStream::connect(&socket),
        )
        .unwrap()
        .payload
    };
    let selections = [
        ("omitted", None),
        ("explore", Some("explore")),
        ("preview", Some("preview")),
        ("default", Some("default")),
        ("all", Some("all")),
    ];
    for (session, tools) in selections {
        let first = pending_with_tools(&world.checkout.home, &world.checkout.root, session, tools);
        assert!(
            first.status.success() && first.stdout.is_empty(),
            "{}",
            stderr(&first)
        );
    }
    trellis::testing::wait_until("all rendering selections have a baseline", || {
        selections.iter().all(|(session, _)| {
            let reply = raw(json!({"session":session,"workspace":world.checkout.root}));
            assert_eq!(reply["result"]["registered"], false, "{reply}");
            assert_eq!(reply["result"]["events"], json!([]), "{reply}");
            reply["result"]["ready"] == true
        })
    });
    assert_eq!(hook_status(&world)["hookSessions"], 5);
    world.emitting();
    let imported = world.run(&[]);
    assert_eq!(
        reply(&imported)["outcome"],
        "imported",
        "{}",
        stderr(&imported)
    );

    // Refused selections must not consume this session's pending event.
    for invalid in [
        Value::Null,
        json!(7),
        json!([]),
        json!({}),
        json!("full"),
        json!("unknown"),
    ] {
        let refused =
            raw(json!({"session":"omitted","workspace":world.checkout.root,"toolSet":invalid}));
        assert!(
            refused["error"]
                .as_str()
                .unwrap()
                .starts_with("invalid_request: toolSet must be default, all, explore or preview"),
            "{refused}"
        );
    }
    let refused = raw(
        json!({"session":"omitted","workspace":world.checkout.root,"toolSet":"explore","extra":true}),
    );
    assert!(
        refused["error"]
            .as_str()
            .unwrap()
            .starts_with("invalid_request"),
        "{refused}"
    );

    for (session, tools) in selections {
        let mut lines = String::new();
        trellis::testing::wait_until("the selected guidance delivers fresh evidence", || {
            let output =
                pending_with_tools(&world.checkout.home, &world.checkout.root, session, tools);
            assert!(output.status.success(), "{}", stderr(&output));
            lines.push_str(std::str::from_utf8(&output.stdout).unwrap());
            !lines.is_empty()
        });
        assert_eq!(lines.lines().count(), 1, "{lines}");
        assert!(
            lines.starts_with("Trellis: JavaScript semantic evidence is fresh at index revision "),
            "{lines}"
        );
        let guidance = if matches!(tools, Some("explore" | "preview")) {
            "trellis_explore {target:\".\",kind:\"workspace\",aspects:[\"declaration\"]}"
        } else {
            "trellis_workspace_describe"
        };
        assert!(
            lines.ends_with(&format!("{guidance} has the details.\n")),
            "{lines}"
        );
        // A rendering selection is not session identity: none registers or redelivers.
        for next_tools in [
            None,
            Some("explore"),
            Some("preview"),
            Some("default"),
            Some("all"),
        ] {
            let mut payload = json!({"session":session,"workspace":world.checkout.root});
            if let Some(tools) = next_tools {
                payload["toolSet"] = json!(tools);
            }
            let next = raw(payload);
            assert_eq!(
                next["result"],
                json!({"events":[],"registered":false,"ready":true}),
                "{next}"
            );
        }
    }
    assert_eq!(hook_status(&world)["hookSessions"], 5);
    assert_eq!(world.run_ids().len(), 1, "only the owner's manual run");
    assert!(auto_records(&world).is_empty());
}

/// #1463: with no daemon running, the command fails typed and starts none; the hook form
/// prints nothing and exits 0, so the prompt goes on.
#[test]
fn without_a_daemon_the_command_fails_typed_and_the_hook_never_blocks() {
    let (_temp, home, root) = no_daemon();
    let output = pending(&home, &root, SESSION);
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(
        stderr(&output).contains("daemon_unavailable"),
        "{}",
        stderr(&output)
    );
    let hooked = hook_in(&home, &root, SESSION);
    assert!(hooked.status.success());
    assert!(hooked.stdout.is_empty() && hooked.stderr.is_empty());
    assert!(!home.join("daemon.pid").exists(), "a daemon was started");
    let socket = trellis::daemon::SocketPaths::new(&support::data_dir(&home)).socket;
    assert!(!socket.exists(), "a daemon was started");
}

/// #1463: a session ID that is empty, longer than 128 bytes or not printable ASCII is refused
/// as `invalid_request` before any daemon is reached.
#[test]
fn an_invalid_session_id_is_refused_before_the_daemon() {
    let (_temp, home, root) = no_daemon();
    let long = "x".repeat(129);
    for bad in ["", long.as_str(), "tab\tid", "nl\nid", "\u{e9}t\u{e9}"] {
        let output = pending(&home, &root, bad);
        assert!(!output.status.success(), "{bad:?}");
        let text = stderr(&output);
        assert!(text.contains("invalid_request"), "{bad:?}: {text}");
        assert!(!text.contains("daemon_unavailable"), "{bad:?}: {text}");
    }
    let output = pending(&home, &root, &"x".repeat(128));
    assert!(
        stderr(&output).contains("daemon_unavailable"),
        "a valid ID reaches the daemon"
    );
    assert!(!home.join("daemon.pid").exists());
}

/// Where the CLI under `home` connects, with its directory made.
fn daemon_socket(home: &Path) -> std::path::PathBuf {
    let socket = trellis::daemon::SocketPaths::new(&support::data_dir(home)).socket;
    std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
    socket
}

/// `events pending` under `home`. Its own deadline (2 s) covers the connect, the request and
/// the reply; nothing in these fixtures ever answers or accepts, so the command can only end by
/// that deadline, and a blocked connect or read would instead reach the hang backstop.
fn bounded_pending(home: &Path, root: &Path) -> Output {
    let child = support::cli(home)
        .args(["events", "pending", "--session", SESSION, "--workspace"])
        .arg(root)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    support::output_within_backstop(child, "events pending")
}

/// #1463: a daemon socket that accepts the connection and never answers ends the poll within
/// its bound as `outcome_unknown` (the request may have been delivered, so it is not resent);
/// the hook form still prints nothing and exits 0.
#[test]
fn a_silent_daemon_ends_the_poll_within_its_bound() {
    let (_temp, home, root) = no_daemon();
    let listener = std::os::unix::net::UnixListener::bind(daemon_socket(&home)).unwrap();
    let held = std::thread::spawn(move || {
        // Accept two connections (the command's and the hook's) and answer neither.
        let streams: Vec<_> = (0..2)
            .map(|_| trellis::testing::accept_within_backstop(&listener))
            .collect();
        streams
    });
    let output = bounded_pending(&home, &root);
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(
        stderr(&output).contains("outcome_unknown"),
        "{}",
        stderr(&output)
    );
    let hooked = hook_in(&home, &root, SESSION);
    assert!(hooked.status.success() && hooked.stdout.is_empty());
    drop(held.join().unwrap());
}

/// One raw non-blocking connect to `path`, independent of the code under test: `None` once it
/// does not land at once (the accept queue is full).
fn queue_one(path: &Path) -> Option<std::os::fd::OwnedFd> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    let bytes = path.as_os_str().as_encoded_bytes();
    let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    address.sun_family = libc::AF_UNIX as libc::sa_family_t;
    for (slot, byte) in address.sun_path.iter_mut().zip(bytes) {
        *slot = *byte as libc::c_char;
    }
    let length = std::mem::offset_of!(libc::sockaddr_un, sun_path) + bytes.len() + 1;
    let socket = unsafe { OwnedFd::from_raw_fd(libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0)) };
    let fd = socket.as_raw_fd();
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    assert!(unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } >= 0);
    let connected = unsafe {
        libc::connect(
            fd,
            (&raw const address).cast::<libc::sockaddr>(),
            length as libc::socklen_t,
        )
    };
    (connected == 0).then_some(socket)
}

/// #1463: a daemon socket whose accept queue is full fails the poll's one connect at once as
/// `daemon_unavailable`, with nothing sent and no second attempt. (Linux would block a plain
/// connect here; macOS refuses it.)
#[test]
fn a_full_accept_queue_fails_the_poll_at_once() {
    use std::os::fd::AsRawFd;
    let (_temp, home, root) = no_daemon();
    let socket = daemon_socket(&home);
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    assert_eq!(unsafe { libc::listen(listener.as_raw_fd(), 1) }, 0);
    let queued: Vec<_> = std::iter::from_fn(|| queue_one(&socket)).take(64).collect();
    assert!(queued.len() < 64, "the accept queue never filled");
    let output = bounded_pending(&home, &root);
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(
        stderr(&output).contains("daemon_unavailable"),
        "{}",
        stderr(&output)
    );
    let hooked = hook_in(&home, &root, SESSION);
    assert!(hooked.status.success() && hooked.stdout.is_empty());
}

/// The hook `trellis install --hooks` writes (#1378), with `$TRELLIS` and `$ROOT` for its
/// absolute paths: it reads the session from the hook's JSON input (amendment A1).
const INSTALLED_HOOK: &str = r#""$TRELLIS" events pending --hook-input --workspace "$ROOT" 2>/dev/null || true # trellis:events"#;

/// Run the installed hook with `input` on stdin, as a client runs it.
fn installed_hook(home: &Path, root: &Path, input: &str) -> Output {
    use std::io::Write;
    let cli = support::cli(home);
    let mut sh = Command::new("/bin/sh");
    for (key, value) in cli.get_envs() {
        match value {
            Some(value) => sh.env(key, value),
            None => sh.env_remove(key),
        };
    }
    let mut child = sh
        .current_dir(root)
        .env("TRELLIS", env!("CARGO_BIN_EXE_trellis"))
        .env("ROOT", root)
        .args(["-c", INSTALLED_HOOK])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

/// The daemon's read-only answer about the checkout's hook sessions (amendment A2).
fn hook_status(world: &World) -> Value {
    let socket = trellis::daemon::SocketPaths::new(&support::data_dir(&world.checkout.home)).socket;
    let request = trellis::daemon::protocol::Request {
        id: 1,
        operation: "events_hook_status".into(),
        payload: json!({"workspace": world.checkout.root}),
    };
    let reply = trellis::daemon::client::call(&request, true, || {
        std::os::unix::net::UnixStream::connect(&socket)
    })
    .unwrap();
    reply.payload["result"].clone()
}

/// #1378 (A1 and A2): the installed hook takes its session from the hook input, with no `jq`;
/// the daemon's hook status then counts that session without registering, polling or
/// evicting anything itself.
#[test]
fn the_installed_hook_reads_its_session_from_the_hook_input() {
    let world = git_auto_world();
    let status = hook_status(&world);
    assert_eq!(
        status,
        json!({"hookSessions": 0, "newestPollAgeSec": null, "turnBaselines": 0, "newestGradeAgeSec": null})
    );
    let input =
        json!({"session_id": SESSION, "hook_event_name": "UserPromptSubmit", "prompt": "hi"});
    let first = installed_hook(
        &world.checkout.home,
        &world.checkout.root,
        &input.to_string(),
    );
    assert!(first.status.success(), "{}", stderr(&first));
    assert!(first.stdout.is_empty(), "registration prints nothing");
    let status = hook_status(&world);
    assert_eq!(status["hookSessions"], 1, "{status}");
    assert!(status["newestPollAgeSec"].as_u64().is_some(), "{status}");
    // Asking again registers nothing new.
    assert_eq!(hook_status(&world)["hookSessions"], 1);
    // The session is the one --session names: a poll with it is not a registration.
    let socket = trellis::daemon::SocketPaths::new(&support::data_dir(&world.checkout.home)).socket;
    let request = trellis::daemon::protocol::Request {
        id: 1,
        operation: "events_pending".into(),
        payload: json!({"session": SESSION, "workspace": world.checkout.root}),
    };
    let reply = trellis::daemon::client::call(&request, false, || {
        std::os::unix::net::UnixStream::connect(&socket)
    })
    .unwrap();
    assert_eq!(
        reply.payload["result"]["registered"], false,
        "{}",
        reply.payload
    );

    // Input without a valid session_id: the hook prints nothing and never blocks; the command
    // itself fails typed and reaches no daemon.
    for bad in ["", "{}", r#"{"session_id":""}"#, "not json"] {
        let hooked = installed_hook(&world.checkout.home, &world.checkout.root, bad);
        assert!(
            hooked.status.success() && hooked.stdout.is_empty(),
            "{bad:?}"
        );
    }
    assert_eq!(hook_status(&world)["hookSessions"], 1);
    let mut command = world.checkout.cli();
    let output = command
        .args(["events", "pending", "--hook-input", "--workspace"])
        .arg(&world.checkout.root)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(
        stderr(&output).contains("invalid_request"),
        "{}",
        stderr(&output)
    );
    // --session and --hook-input are mutually exclusive.
    let mut command = world.checkout.cli();
    let output = command
        .args(["events", "pending", "--hook-input", "--session", SESSION])
        .output()
        .unwrap();
    assert!(!output.status.success());
}
