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
    support::cli(home)
        .args(["events", "pending", "--session", session, "--workspace"])
        .arg(root)
        .output()
        .unwrap()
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
