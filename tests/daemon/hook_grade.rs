#![cfg(feature = "test-support")]
//! #1375: `trellis hook grade` grades each agent turn against the rules. The prompt hook
//! records the turn's baseline in the daemon; the stop hook reports what the turn added or
//! fixed, as the client's hook JSON, and prints nothing when nothing changed. Every outcome
//! exits 0, and every "not checked" outcome is typed.
//!
//! The CLI tests run the installed command against a fixture daemon; the in-process tests hold
//! the Architecture owner or the worker, or release a revision, at the point they test.
use crate::cli::{FixtureDaemon, command, isolated_command};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};
use trellis::daemon::hook_turn::{BASELINE_IDLE, BORROW_RESERVE, DIFF_RESERVE, Phase, TurnArgs};
use trellis::daemon::registry::{CheckoutOptions, CheckoutRegistry, CheckoutRuntime};
use trellis::model::IndexPin;
use trellis::store::{
    Store,
    topology::{TopologyRoots, WorkspaceIdentity},
};

const RULES: &str = "version = 1\n[layers.high]\norder = 1\npaths = [\"src/high.rs\"]\n\
    [layers.low]\norder = 2\npaths = [\"src/low.rs\"]\n\
    [layers.peer]\norder = 2\npaths = [\"src/peer.rs\"]\n";
const CLEAN: &str = "pub fn run() {}\n";
const UPWARD: &str = "pub fn run() { crate::high::target(); }\n";
/// A reference from the `peer` layer to its peer `low`.
const CROSS_PEER: &str = "pub fn side() { crate::low::run(); }\n";

fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args(["-c", "core.hooksPath=/dev/null"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// The checkout's files: `low.rs` as given, the rest clean, and the rules.
fn write_sources(root: &Path, low: &str) {
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join(".trellis")).unwrap();
    for (path, text) in [
        ("src/lib.rs", "mod high; mod low; mod peer;\n"),
        ("src/high.rs", "pub fn target() {}\n"),
        ("src/low.rs", low),
        ("src/peer.rs", "pub fn side() {}\n"),
        (".trellis/rules.toml", RULES),
    ] {
        fs::write(root.join(path), text).unwrap();
    }
}

/// A Git checkout indexed by a fixture daemon under its own HOME.
struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
    _daemon: FixtureDaemon,
}

impl Fixture {
    fn new(low: &str) -> Self {
        let temp = tempfile::TempDir::new().unwrap();
        let root = temp.path().join("source");
        write_sources(&root, low);
        git(&root, &["init", "-q"]);
        let root = root.canonicalize().unwrap();
        let home = temp.path().join("home");
        let daemon = FixtureDaemon::new(&home);
        let fixture = Self {
            _temp: temp,
            root,
            home,
            _daemon: daemon,
        };
        fixture.index();
        fixture
    }

    /// Publish the working tree, as the watcher would; the published revision.
    fn index(&self) -> u64 {
        let indexed = command(&self.root, &self.home, "index").output().unwrap();
        crate::child::assert_cli_success(&indexed, "indexed");
        let indexed: Value = serde_json::from_slice(&indexed.stdout).unwrap();
        indexed["publishedRevision"]["indexRevision"]
            .as_u64()
            .unwrap()
    }

    fn edit(&self, path: &str, text: &str) -> u64 {
        fs::write(self.root.join(path), text).unwrap();
        self.index()
    }

    /// `trellis doctor`'s `gradeHook` for the checkout (part 2): the daemon's turn baselines.
    /// Doctor only reads; its client paths all point into the fixture's HOME.
    fn doctor_grade(&self) -> Value {
        let output = isolated_command(&self.home)
            .args(["doctor", "--json", "--workspace"])
            .arg(&self.root)
            .env("CODEX_HOME", self.home.join(".codex"))
            .env("XDG_CONFIG_HOME", self.home.join(".config"))
            .output()
            .unwrap();
        crate::child::assert_cli_success(&output, "doctor");
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        report["gradeHook"].clone()
    }

    /// Run the hook for `event` in turn `turn`, from the checkout's `src` directory.
    fn hook(&self, event: &str, turn: &str, flags: &[&str]) -> Output {
        hook(
            &self.home,
            &json!({"session_id": "session-1", "hook_event_name": event, "prompt_id": turn,
                "cwd": self.root.join("src"), "transcript_path": "/dev/null",
                "stop_hook_active": false}),
            flags,
        )
    }
}

/// `trellis hook grade --client claude` with `input` on stdin, under `home`.
fn hook(home: &Path, input: &Value, flags: &[&str]) -> Output {
    let flags = if flags.contains(&"--client") {
        flags.to_vec()
    } else {
        [&["--client", "claude"][..], flags].concat()
    };
    let mut child = isolated_command(home)
        .args(["hook", "grade"])
        .args(flags)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.to_string().as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "the hook always exits 0: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

/// The one JSON object a hook printed.
fn printed(output: &Output) -> Value {
    let text = String::from_utf8_lossy(&output.stdout);
    assert_eq!(text.lines().count(), 1, "one JSON line: {text}");
    serde_json::from_str(&text).unwrap_or_else(|_| panic!("not JSON: {text}"))
}

fn silent(output: &Output) {
    assert!(
        output.stdout.is_empty(),
        "expected no output: {}",
        String::from_utf8_lossy(&output.stdout)
    );
}

fn rows<'a>(text: &'a str, kind: &str) -> Vec<&'a str> {
    let prefix = format!("- {kind}: ");
    text.lines()
        .filter(|line| line.starts_with(&prefix))
        .collect()
}

/// Test 3 (A1): an edit that adds an upward reference is exactly that new deviation, with its
/// file pair, layers, rule and sample, sent to Claude as `additionalContext`. A later turn's
/// cross-peer reference is exactly that one, sent to Codex as a block.
#[test]
fn the_hook_reports_exactly_the_deviation_a_turn_added() {
    let fixture = Fixture::new(CLEAN);
    let start = fixture.index();
    silent(&fixture.hook("UserPromptSubmit", "p1", &[]));
    let head = fixture.edit("src/low.rs", UPWARD);
    let graded = printed(&fixture.hook("Stop", "p1", &[]));
    assert_eq!(
        graded.as_object().unwrap().keys().collect::<Vec<_>>(),
        ["hookSpecificOutput"],
        "{graded}"
    );
    assert_eq!(graded["hookSpecificOutput"]["hookEventName"], "Stop");
    let text = graded["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert!(
        text.starts_with(&format!(
            "Trellis: this turn added 1 architecture deviation (rules at index revision {head}, turn start {start}).\n"
        )),
        "{text}"
    );
    let new = rows(text, "new");
    assert_eq!(new.len(), 1, "{text}");
    assert!(
        new[0].starts_with(
            "- new: `src/low.rs` (layer `low`) -> `src/high.rs` (layer `high`), rule `$layers`, at `src/low.rs:1`"
        ),
        "{text}"
    );
    assert!(rows(text, "fixed").is_empty(), "{text}");
    assert!(
        text.ends_with("trellis_rules_explain explains a row."),
        "{text}"
    );

    // The next turn adds a cross-peer reference: only that one is new.
    silent(&fixture.hook("UserPromptSubmit", "p2", &["--client", "codex"]));
    fixture.edit("src/peer.rs", CROSS_PEER);
    let graded = printed(&fixture.hook("Stop", "p2", &["--client", "codex"]));
    assert_eq!(graded["decision"], "block", "{graded}");
    let text = graded["reason"].as_str().unwrap();
    let new = rows(text, "new");
    assert_eq!(new.len(), 1, "{text}");
    assert!(
        new[0].starts_with(
            "- new: `src/peer.rs` (layer `peer`) -> `src/low.rs` (layer `low`), rule `$layers`, at `src/peer.rs:1`"
        ),
        "{text}"
    );
    assert!(rows(text, "fixed").is_empty(), "{text}");
}

/// Test 4 (A2): a body edit that changes no reference prints nothing and exits 0, though the
/// turn was checked; a deviation that was already there is not this turn's.
#[test]
fn a_turn_that_changes_no_architecture_prints_nothing() {
    let fixture = Fixture::new(UPWARD);
    assert_eq!(fixture.doctor_grade()["state"], "never_recorded");
    silent(&fixture.hook("UserPromptSubmit", "p1", &[]));
    // Doctor's daemon status (part 2): the turn is recorded, not yet graded.
    let status = fixture.doctor_grade();
    assert_eq!(
        (&status["state"], &status["turnBaselines"]),
        (&json!("recorded"), &json!(1)),
        "{status}"
    );
    fixture.edit(
        "src/low.rs",
        "// A comment.\npub fn run() { let _unused = 1; crate::high::target(); }\n",
    );
    silent(&fixture.hook("Stop", "p1", &[]));
    let checked = printed(&fixture.hook("Stop", "p1", &["--format", "json"]));
    assert_eq!(
        checked,
        json!({"outcome": "checked", "report": null, "output": null})
    );
    let status = fixture.doctor_grade();
    assert_eq!(status["state"], "graded", "{status}");
    assert!(status["newestGradeAgeSec"].is_u64(), "{status}");
}

/// Test 5: a turn that only removes a deviation tells the user, not the agent.
#[test]
fn a_turn_that_only_fixes_a_deviation_tells_the_user_only() {
    let fixture = Fixture::new(UPWARD);
    for client in ["claude", "codex"] {
        if client == "codex" {
            fixture.edit("src/low.rs", UPWARD);
        }
        silent(&fixture.hook("UserPromptSubmit", client, &["--client", client]));
        fixture.edit("src/low.rs", CLEAN);
        let graded = printed(&fixture.hook("Stop", client, &["--client", client]));
        assert_eq!(
            graded.as_object().unwrap().keys().collect::<Vec<_>>(),
            ["systemMessage"],
            "{client}: {graded}"
        );
        let text = graded["systemMessage"].as_str().unwrap();
        assert!(
            text.starts_with("Trellis: this turn fixed 1 architecture deviation ("),
            "{text}"
        );
        let fixed = rows(text, "fixed");
        assert_eq!(fixed.len(), 1, "{text}");
        assert!(
            fixed[0].starts_with("- fixed: `src/low.rs` (layer `low`) -> `src/high.rs`"),
            "{text}"
        );
        assert!(!text.contains("Fix the reference"), "{text}");
    }
}

/// Test 7: with no daemon, begin prints nothing, grade tells the user `daemon_unavailable`,
/// both exit 0, and no daemon is started.
#[test]
fn without_a_daemon_the_hook_is_not_checked_and_starts_none() {
    let temp = tempfile::TempDir::new().unwrap();
    let root = temp.path().join("source");
    write_sources(&root, CLEAN);
    git(&root, &["init", "-q"]);
    let home = temp.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let input = |event: &str| json!({"session_id": "s", "hook_event_name": event, "prompt_id": "p", "cwd": root});
    silent(&hook(&home, &input("UserPromptSubmit"), &[]));
    assert_eq!(
        printed(&hook(&home, &input("Stop"), &[])),
        json!({"systemMessage": "Trellis: architecture not checked this turn (daemon not running)."})
    );
    let typed = printed(&hook(&home, &input("Stop"), &["--format", "json"]));
    assert_eq!(typed["outcome"], "not_checked");
    assert_eq!(typed["reason"], "daemon_unavailable");
    let mut dirs = vec![home.clone()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            assert!(
                !path.ends_with("daemon.lock"),
                "a daemon was started: {}",
                path.display()
            );
            if path.is_dir() {
                dirs.push(path);
            }
        }
    }
}

/// Test 8: a grade with no begin for its turn, or for another turn ID, is `no_baseline`; the
/// matching turn is graded. Malformed input is `invalid_input`.
#[test]
fn a_grade_without_its_turns_begin_is_no_baseline() {
    let fixture = Fixture::new(CLEAN);
    let no_baseline =
        json!({"systemMessage": "Trellis: architecture not checked this turn (no turn baseline)."});
    assert_eq!(printed(&fixture.hook("Stop", "p1", &[])), no_baseline);
    silent(&fixture.hook("UserPromptSubmit", "p1", &[]));
    assert_eq!(printed(&fixture.hook("Stop", "p2", &[])), no_baseline);
    let typed = printed(&fixture.hook("Stop", "p2", &["--format", "json"]));
    assert_eq!(typed["reason"], "no_baseline");
    silent(&fixture.hook("Stop", "p1", &[]));

    let invalid = json!({"systemMessage": "Trellis: architecture not checked this turn (invalid hook input)."});
    for input in [
        json!({"hook_event_name": "Stop", "cwd": fixture.root}),
        json!({"session_id": "s", "cwd": fixture.root}),
        json!({"session_id": "s\u{7}", "hook_event_name": "Stop"}),
        json!(["not", "an", "object"]),
    ] {
        assert_eq!(
            printed(&hook(&fixture.home, &input, &[])),
            invalid,
            "{input}"
        );
    }
}

/// Test 9: the same result is reported once a turn. In report mode a repeat is silent; with
/// `--fail-on new` the stop is blocked once, then allowed with a user-only reminder; a changed
/// result blocks again.
#[test]
fn a_result_reaches_the_agent_once_and_fail_on_new_blocks_once() {
    let fixture = Fixture::new(CLEAN);
    silent(&fixture.hook("UserPromptSubmit", "p1", &[]));
    fixture.edit("src/low.rs", UPWARD);
    let blocked = printed(&fixture.hook("Stop", "p1", &["--fail-on", "new"]));
    assert_eq!(blocked["decision"], "block", "{blocked}");
    assert_eq!(rows(blocked["reason"].as_str().unwrap(), "new").len(), 1);
    let continued = |flags: &[&str]| {
        hook(
            &fixture.home,
            &json!({"session_id": "session-1", "hook_event_name": "Stop", "prompt_id": "p1",
                "cwd": fixture.root, "stop_hook_active": true}),
            flags,
        )
    };
    assert_eq!(
        printed(&continued(&["--fail-on", "new"])),
        json!({"systemMessage": "Trellis: 1 new architecture deviation remains this turn."})
    );
    silent(&continued(&[]));

    // A changed result is reported again.
    fixture.edit("src/peer.rs", CROSS_PEER);
    let blocked = printed(&continued(&["--fail-on", "new"]));
    assert_eq!(blocked["decision"], "block", "{blocked}");
    assert_eq!(rows(blocked["reason"].as_str().unwrap(), "new").len(), 2);
    silent(&continued(&[]));
    silent(&continued(&["--client", "codex"]));
}

/// A bound no turn here reaches, however busy the host is.
const LONG: Duration = Duration::from_secs(60);

/// A turn's clock: the real one until a test sets the instant it stops at.
type StoppedAt = Arc<std::sync::OnceLock<Instant>>;

/// A checkout served by an in-process registry, settled with its head's core built.
struct InProcess {
    _base: tempfile::TempDir,
    root: PathBuf,
    registry: Arc<tokio::sync::Mutex<CheckoutRegistry>>,
    runtime: Arc<CheckoutRuntime>,
    key: String,
}

impl InProcess {
    async fn new(low: &str) -> Self {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("checkout");
        write_sources(&root, low);
        let identity = WorkspaceIdentity::discover(Some(&root), &root)
            .unwrap()
            .attach_marker()
            .unwrap();
        let roots =
            TopologyRoots::isolated_for_tests(base.path().join("cache"), base.path().join("data"));
        let store = trellis::testing::retry_admission(|| {
            Store::open(
                roots.clone(),
                WorkspaceIdentity::discover(Some(&root), &root)
                    .unwrap()
                    .attach_marker()
                    .unwrap(),
            )
        });
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let leader = trellis::index_coordinator::establish_serving_session(
            &store,
            Some(&trellis::indexer::IndexOptions::new(root.clone())),
            &cancel,
        )
        .unwrap();
        leader.verify().unwrap();
        drop(leader);
        drop(store);
        let mut registry = CheckoutRegistry::with_roots(roots);
        registry
            .register(&identity, CheckoutOptions(json!({})))
            .unwrap();
        registry.attach_launch(1, &identity).unwrap();
        let runtime = registry.activate(&identity.root_key).unwrap();
        runtime
            .settled_for_tests(None)
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        Self {
            _base: base,
            root,
            registry: Arc::new(tokio::sync::Mutex::new(registry)),
            runtime,
            key: identity.root_key,
        }
    }

    /// One `hook_turn` of turn `turn` within the client bound `wait`, and how long it took.
    async fn turn(&self, phase: Phase, turn: &str, wait: Duration) -> (Value, Duration) {
        self.turn_of(phase, Some(turn), wait).await
    }

    /// [`Self::turn`], with or without a turn ID.
    async fn turn_of(&self, phase: Phase, turn: Option<&str>, wait: Duration) -> (Value, Duration) {
        self.spawn_turn(phase, turn, wait).await.unwrap()
    }

    /// [`Self::turn_of`], running until the test awaits it.
    fn spawn_turn(
        &self,
        phase: Phase,
        turn: Option<&str>,
        wait: Duration,
    ) -> tokio::task::JoinHandle<(Value, Duration)> {
        self.spawn_turn_as("s", phase, turn, wait)
    }

    /// One `hook_turn` of `session`'s turn `turn` within `wait`, as [`Self::turn`].
    async fn turn_as(&self, session: &str, phase: Phase, turn: &str, wait: Duration) -> Value {
        self.spawn_turn_as(session, phase, Some(turn), wait)
            .await
            .unwrap()
            .0
    }

    /// [`Self::spawn_turn`] for `session`.
    fn spawn_turn_as(
        &self,
        session: &str,
        phase: Phase,
        turn: Option<&str>,
        wait: Duration,
    ) -> tokio::task::JoinHandle<(Value, Duration)> {
        let deadline = Instant::now() + TurnArgs::daemon_budget(wait);
        self.spawn_turn_on(session, phase, turn, deadline, StoppedAt::default())
    }

    /// [`Self::spawn_turn_as`] by `deadline`, on a clock that a test can stop.
    fn spawn_turn_on(
        &self,
        session: &str,
        phase: Phase,
        turn: Option<&str>,
        deadline: Instant,
        clock: StoppedAt,
    ) -> tokio::task::JoinHandle<(Value, Duration)> {
        let args = TurnArgs {
            phase,
            session: session.into(),
            turn: turn.map(str::to_owned),
            agent: None,
            wait: LONG,
        };
        let (registry, runtime, key) = (
            self.registry.clone(),
            self.runtime.clone(),
            self.key.clone(),
        );
        let handle = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            let started = Instant::now();
            let now = || clock.get().copied().unwrap_or_else(Instant::now);
            let outcome = trellis::daemon::registry::hook_turn(
                &registry, &handle, &runtime, &key, &args, &now, deadline,
            )
            .unwrap();
            (outcome, started.elapsed())
        })
    }

    /// One `hook_turn` whose clock stops `reserve` before its deadline once it reached `point`,
    /// where its wait for the Architecture owner ends: it then answers without the owner, and
    /// no real time, on however busy a host, passes the deadline (#1887).
    async fn turn_out_of_owner_time(
        &self,
        phase: Phase,
        turn: &str,
        point: &'static str,
        reserve: Duration,
    ) -> Value {
        let deadline = Instant::now() + LONG;
        let clock = StoppedAt::default();
        let stop = clock.clone();
        self.registry
            .lock()
            .await
            .set_turn_hook_for_tests(Arc::new(move |seen| {
                if seen == point {
                    let _ = stop.set(deadline - reserve);
                }
            }));
        let (outcome, _) = self
            .spawn_turn_on("s", phase, Some(turn), deadline, clock.clone())
            .await
            .unwrap();
        assert!(clock.get().is_some(), "{point} was not reached: {outcome}");
        outcome
    }

    /// Pause `hook_turn` once at `point`: the returned receiver hears it arrive, and the
    /// sender releases it.
    async fn pause_at(
        &self,
        point: &'static str,
    ) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
        let (reached_tx, reached) = std::sync::mpsc::channel();
        let (release, release_rx) = std::sync::mpsc::channel::<()>();
        let release_rx = std::sync::Mutex::new(release_rx);
        let once = std::sync::atomic::AtomicBool::new(false);
        self.registry
            .lock()
            .await
            .set_turn_hook_for_tests(Arc::new(move |seen| {
                if seen == point && !once.swap(true, std::sync::atomic::Ordering::AcqRel) {
                    let _ = reached_tx.send(());
                    let _ = release_rx
                        .lock()
                        .unwrap()
                        .recv_timeout(trellis::testing::HANG_BACKSTOP);
                }
            }));
        (reached, release)
    }

    async fn begin(&self, turn: &str) -> IndexPin {
        self.begin_of(Some(turn)).await
    }

    /// `session`'s begin of turn `turn`: the turn start, and whether its baseline borrowed the
    /// start's result (part 3).
    async fn begin_as(&self, session: &str, turn: &str) -> (IndexPin, bool) {
        let outcome = self.turn_as(session, Phase::Begin, turn, LONG).await;
        Self::recorded(&outcome)
    }

    /// What a begin that recorded its baseline answered, as [`Self::begin_as`].
    fn recorded(outcome: &Value) -> (IndexPin, bool) {
        assert_eq!(outcome["outcome"], "recorded", "{outcome}");
        let pin = serde_json::from_value(json!({"indexGeneration": outcome["indexGeneration"],
            "indexRevision": outcome["indexRevision"]}))
        .unwrap();
        (pin, outcome["borrowed"].as_bool().unwrap())
    }

    async fn begin_of(&self, turn: Option<&str>) -> IndexPin {
        let (outcome, _) = self.turn_of(Phase::Begin, turn, LONG).await;
        assert_eq!(outcome["outcome"], "recorded", "{outcome}");
        serde_json::from_value(json!({"indexGeneration": outcome["indexGeneration"],
            "indexRevision": outcome["indexRevision"]}))
        .unwrap()
    }

    /// Begin turn `turn` at a new head whose result the Architecture owner is held building:
    /// begin runs out of time to wait for it, and records the pin only. The owner is released
    /// once begin returns.
    async fn begin_pin_only(&self, turn: &str) -> IndexPin {
        let hold = OwnerHold::at(&self.runtime, "architecture_build_started");
        self.publish(&[("src/peer.rs", "pub fn side() { let _start = 1; }\n")])
            .await;
        let reached = hold.reached;
        tokio::task::spawn_blocking(move || reached.recv_timeout(trellis::testing::HANG_BACKSTOP))
            .await
            .unwrap()
            .expect("the owner builds the new head");
        let outcome = self
            .turn_out_of_owner_time(Phase::Begin, turn, "begin_settled", BORROW_RESERVE)
            .await;
        assert_no_read_waited(&hold.waits);
        let (start, borrowed) = Self::recorded(&outcome);
        assert!(!borrowed, "the start's result was still being built");
        self.runtime
            .browser_scheduler()
            .unwrap()
            .set_architecture_hook_for_tests(Arc::new(|_| {}));
        hold.release.send(()).unwrap();
        self.runtime.settled_for_tests(Some(start)).await.unwrap();
        start
    }

    /// Rebuild the index in place to a new generation, as the worker does once a read finds the
    /// head's stored source damaged (#903): the rebuilt head.
    async fn rebuild_generation(&self) -> IndexPin {
        let before = self.runtime.settled_for_tests(None).await.unwrap();
        let roots = TopologyRoots::isolated_for_tests(
            self._base.path().join("cache"),
            self._base.path().join("data"),
        );
        let identity = WorkspaceIdentity::discover(Some(&self.root), &self.root).unwrap();
        let db = rusqlite::Connection::open(roots.index_db(&identity)).unwrap();
        let damaged = db
            .execute(
                "UPDATE document_versions SET source_bytes=zeroblob(length(source_bytes))
                 WHERE vid IN (SELECT m.vid FROM revision_documents m
                   JOIN native_revisions r ON r.id=m.revision_id
                   JOIN index_metadata i ON r.published_index_revision=i.index_revision)",
                [],
            )
            .unwrap();
        assert!(damaged > 0);
        drop(db);
        let runtime = self.runtime.clone();
        let refused = tokio::task::spawn_blocking(move || runtime.cli_symbols("", 50))
            .await
            .unwrap();
        assert!(
            refused.is_err(),
            "the damaged source schedules the re-index"
        );
        let after = self.runtime.settled_for_tests(None).await.unwrap();
        assert_ne!(after.index_generation, before.index_generation);
        after
    }

    /// Publish `edits` and wait until the checkout settled, the Architecture owner included.
    async fn publish_settled(&self, edits: &[(&str, &str)]) -> IndexPin {
        let head = self.publish(edits).await;
        self.runtime.settled_for_tests(Some(head)).await.unwrap();
        head
    }

    /// The pin route's rules diff from `base` to the head, as `trellis rules diff --base`
    /// reads it: it needs `base` retained.
    async fn pin_route_diff(&self, base: IndexPin) -> anyhow::Result<Value> {
        let runtime = self.runtime.clone();
        tokio::task::spawn_blocking(move || {
            let args = json!({ "base": base });
            let mut check = || Ok(());
            let deadline = Instant::now() + trellis::testing::HANG_BACKSTOP;
            loop {
                runtime.await_architecture_tool("diff", &args, Duration::from_secs(5), &mut check);
                let (response, _) = runtime.evidence_response()?;
                match runtime
                    .architecture_tool(&response, "diff", &args, &mut check)
                    .and_then(|payload| response.finish(payload))
                {
                    // The owner was still building a core: wait for it again.
                    Err(error)
                        if error.to_string().starts_with("deadline_exceeded")
                            && Instant::now() < deadline => {}
                    other => return other,
                }
            }
        })
        .await
        .unwrap()
    }

    /// Write `edits` with the worker held, then publish them.
    async fn publish(&self, edits: &[(&str, &str)]) -> IndexPin {
        let root = self.root.clone();
        let edits: Vec<(String, String)> = edits
            .iter()
            .map(|(path, text)| ((*path).to_owned(), (*text).to_owned()))
            .collect();
        self.runtime.hold_worker_step_for_tests(|| {
            for (path, text) in &edits {
                fs::write(root.join(path), text).unwrap();
            }
        });
        let (runtime, root) = (self.runtime.clone(), self.root.clone());
        let publication = tokio::task::spawn_blocking(move || {
            runtime.cli_index(&trellis::indexer::IndexOptions::new(root))
        })
        .await
        .unwrap()
        .unwrap();
        serde_json::from_value(publication["publishedRevision"].clone()).unwrap()
    }
}

/// A pause at one point of the Architecture owner, which the test releases.
struct OwnerHold {
    reached: std::sync::mpsc::Receiver<()>,
    release: std::sync::mpsc::Sender<()>,
    /// How many reads began to wait for the owner.
    waits: Arc<std::sync::atomic::AtomicUsize>,
}

impl OwnerHold {
    fn at(runtime: &CheckoutRuntime, point: &'static str) -> Self {
        let (reached_tx, reached) = std::sync::mpsc::channel();
        let (release, release_rx) = std::sync::mpsc::channel::<()>();
        let release_rx = std::sync::Mutex::new(release_rx);
        let waits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = waits.clone();
        runtime
            .browser_scheduler()
            .unwrap()
            .set_architecture_hook_for_tests(Arc::new(move |seen| {
                if seen == "architecture_read_waiting" {
                    counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
                if seen == point {
                    let _ = reached_tx.send(());
                    let _ = release_rx
                        .lock()
                        .unwrap()
                        .recv_timeout(trellis::testing::HANG_BACKSTOP);
                }
            }));
        Self {
            reached,
            release,
            waits,
        }
    }
}

/// A turn whose time for the owner has ended must not wait for it: that would spend the reserve
/// it keeps for its answer (#1887). `waits` is [`OwnerHold::waits`].
fn assert_no_read_waited(waits: &std::sync::atomic::AtomicUsize) {
    assert_eq!(
        waits.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "the turn waited for the owner in its reserve"
    );
}

/// Test 6 (A3): with the Architecture owner held mid-build, grade answers `building` when its
/// time to wait for the owner ends; with the worker held on a watcher hint, `catching_up`. Once
/// released, the same turn is graded.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_held_owner_or_watcher_is_not_checked_within_the_bound() {
    let fixture = InProcess::new(CLEAN).await;
    fixture.begin("p1").await;
    let hold = OwnerHold::at(&fixture.runtime, "architecture_build_started");
    fixture.publish(&[("src/low.rs", UPWARD)]).await;
    let reached = hold.reached;
    tokio::task::spawn_blocking(move || reached.recv_timeout(trellis::testing::HANG_BACKSTOP))
        .await
        .unwrap()
        .expect("the owner builds the new head");
    // The owner is still held when this returns.
    let outcome = fixture
        .turn_out_of_owner_time(Phase::Grade, "p1", "grade_settled", DIFF_RESERVE)
        .await;
    assert_no_read_waited(&hold.waits);
    assert_eq!(
        outcome,
        json!({"outcome": "not_checked", "reason": "building"}),
        "{outcome}"
    );
    hold.release.send(()).unwrap();
    let (outcome, _) = fixture
        .turn(Phase::Grade, "p1", Duration::from_secs(60))
        .await;
    assert_eq!(outcome["report"]["counts"]["new"], 1, "{outcome}");

    // The worker holds a watcher hint: the checkout has not captured the disk. Real time does
    // no harm here: past the deadline, a held worker is always `catching_up`.
    let (resume, worker) = hold_watcher(&fixture).await;
    let wait = Duration::from_secs(1);
    // A fixed margin over the bound: the hook's wait never stretches past it.
    let bound = wait + Duration::from_secs(5);
    let (outcome, took) = fixture.turn(Phase::Grade, "p1", wait).await;
    assert_eq!(
        outcome,
        json!({"outcome": "not_checked", "reason": "catching_up"}),
        "{outcome}"
    );
    assert!(took < bound, "{took:?}");
    let (outcome, _) = fixture.turn(Phase::Begin, "p2", wait).await;
    assert_eq!(outcome["reason"], "catching_up", "begin settles too");
    resume.send(()).unwrap();
    assert!(worker.await.unwrap(), "the checkout has a watcher");
}

/// Test 10 (pin-only): a turn whose begin found the start's result still being built keeps
/// the pin only, so once its start revision was released past its grace it is
/// `baseline_released`; when the rules file also changed, a borrowed result of the old file is
/// not used either, and the turn is `rules_changed`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_released_turn_start_is_not_checked() {
    let fixture = InProcess::new(CLEAN).await;
    let start = fixture.begin_pin_only("p1").await;
    let head = fixture.publish(&[("src/low.rs", UPWARD)]).await;
    fixture.runtime.settled_for_tests(Some(head)).await.unwrap();
    let runtime = fixture.runtime.clone();
    tokio::task::spawn_blocking(move || runtime.release_past_grace_for_tests(start))
        .await
        .unwrap()
        .unwrap();
    let (outcome, _) = fixture
        .turn(Phase::Grade, "p1", Duration::from_secs(60))
        .await;
    assert_eq!(
        outcome,
        json!({"outcome": "not_checked", "reason": "baseline_released"})
    );

    // A fresh store: the release above moved this one's retention clock.
    let fixture = InProcess::new(CLEAN).await;
    let (start, borrowed) = fixture.begin_as("s", "p2").await;
    assert!(borrowed);
    let rules = format!("{RULES}[layers.extra]\norder = 3\npaths = [\"src/lib.rs\"]\n");
    let head = fixture
        .publish(&[(".trellis/rules.toml", &rules), ("src/low.rs", CLEAN)])
        .await;
    fixture.runtime.settled_for_tests(Some(head)).await.unwrap();
    let runtime = fixture.runtime.clone();
    tokio::task::spawn_blocking(move || runtime.release_past_grace_for_tests(start))
        .await
        .unwrap()
        .unwrap();
    let (outcome, _) = fixture
        .turn(Phase::Grade, "p2", Duration::from_secs(60))
        .await;
    assert_eq!(
        outcome,
        json!({"outcome": "not_checked", "reason": "rules_changed"})
    );
}

/// Test 10 (part 3): a turn whose begin borrowed the start's result is graded from it after
/// the index released the start revision past its grace, and after the owner evicted its
/// result: the deviation is reported, exactly as the pin route reported it before the release.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_long_turn_is_graded_from_its_borrowed_start() {
    let fixture = InProcess::new(CLEAN).await;
    let (start, borrowed) = fixture.begin_as("s", "p1").await;
    assert!(borrowed, "the owner had the start's result");
    fixture.publish_settled(&[("src/low.rs", UPWARD)]).await;
    // Two more publications, each built: the owner no longer keeps the start's result.
    for text in [
        "pub fn side() { let _a = 1; }\n",
        "pub fn side() { let _b = 2; }\n",
    ] {
        fixture.publish_settled(&[("src/peer.rs", text)]).await;
    }
    let before = fixture.pin_route_diff(start).await.unwrap();
    let runtime = fixture.runtime.clone();
    tokio::task::spawn_blocking(move || runtime.release_past_grace_for_tests(start))
        .await
        .unwrap()
        .unwrap();
    let released = fixture.pin_route_diff(start).await.unwrap_err().to_string();
    assert!(
        released.starts_with("pin_expired") || released.starts_with("revision conflict"),
        "the pin route can no longer grade the turn: {released}"
    );
    let (outcome, _) = fixture
        .turn(Phase::Grade, "p1", Duration::from_secs(60))
        .await;
    let mut report = trellis::daemon::hook_turn::summarize(&before).unwrap();
    report["repeat"] = json!(false);
    assert_eq!(outcome, json!({"outcome": "checked", "report": report}));
    assert_eq!(outcome["report"]["counts"]["new"], 1, "{outcome}");
    assert_eq!(outcome["report"]["new"][0]["source"], "src/low.rs");
}

/// #1536: the Architecture owner keeps each core's whole-checkout evaluation with its app
/// assignment, so grade's rules diff evaluates neither the borrowed start nor the head. The
/// report is exactly the one the pin route reports.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn grade_evaluates_neither_side_the_owner_built() {
    let fixture = InProcess::new(CLEAN).await;
    let (start, borrowed) = fixture.begin_as("s", "p1").await;
    assert!(borrowed, "the owner had the start's result");
    let head = fixture.publish_settled(&[("src/low.rs", UPWARD)]).await;
    let (outcome, _) = fixture
        .turn(Phase::Grade, "p1", Duration::from_secs(60))
        .await;
    let start_evaluations = fixture
        .registry
        .lock()
        .await
        .borrowed_evaluations_for_tests();
    assert_eq!(start_evaluations, [0], "the start was not evaluated again");
    let head_core = fixture
        .runtime
        .browser_scheduler()
        .unwrap()
        .architecture_core_for_tests(head)
        .expect("the owner published the head");
    assert_eq!(head_core.diff_check_evaluations(), 0, "nor was the head");
    let before = fixture.pin_route_diff(start).await.unwrap();
    let mut report = trellis::daemon::hook_turn::summarize(&before).unwrap();
    report["repeat"] = json!(false);
    assert_eq!(outcome, json!({"outcome": "checked", "report": report}));
    assert_eq!(outcome["report"]["counts"]["new"], 1, "{outcome}");
}

/// #1541 review: grade compares the head's generation once settled, then waits for the owner
/// and admits the diff's own read. When an in-place rebuild replaces the generation in
/// between, the borrowed start result is never diffed against the new generation's head: the
/// turn is `baseline_released`, with no report, as on the pin route.
///
/// The same holds when the rules file also changed while grade was paused: the generation is
/// compared before either route, so the pin route's refusal of the start is not
/// `rules_changed`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_generation_replaced_while_grade_waits_releases_the_borrowed_start() {
    for rules_edit in [false, true] {
        let fixture = InProcess::new(CLEAN).await;
        let (start, borrowed) = fixture.begin_as("s", "p1").await;
        assert!(borrowed);
        fixture.publish_settled(&[("src/low.rs", UPWARD)]).await;
        let (reached, release) = fixture.pause_at("grade_settled").await;
        let grade = fixture.spawn_turn(Phase::Grade, Some("p1"), Duration::from_secs(60));
        arrived(reached).await;
        if rules_edit {
            let rules = format!("{RULES}[layers.extra]\norder = 3\npaths = [\"src/lib.rs\"]\n");
            fs::write(fixture.root.join(".trellis/rules.toml"), rules).unwrap();
        }
        let rebuilt = fixture.rebuild_generation().await;
        assert_ne!(rebuilt.index_generation, start.index_generation);
        release.send(()).unwrap();
        let (outcome, _) = grade.await.unwrap();
        assert_eq!(
            outcome,
            json!({"outcome": "not_checked", "reason": "baseline_released"}),
            "rules edited: {rules_edit}"
        );
    }
}

/// Q4: at most four distinct results are borrowed across the daemon. A session at a result
/// already borrowed shares it; past the cap a baseline keeps the pin only, and once its start
/// is released the turn is `baseline_released`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn past_the_borrow_cap_a_turn_keeps_only_its_pin() {
    use trellis::daemon::hook_turn::MAX_BORROWED;
    let fixture = InProcess::new(CLEAN).await;
    for n in 0..MAX_BORROWED {
        if n > 0 {
            let text = format!("pub fn side() {{ let _n = {n}; }}\n");
            fixture.publish_settled(&[("src/peer.rs", &text)]).await;
        }
        let (_, borrowed) = fixture.begin_as(&format!("s{n}"), "p").await;
        assert!(borrowed, "session {n}");
    }
    let (_, shared) = fixture.begin_as("shared", "p").await;
    assert!(shared, "the head's result is borrowed already");
    let borrowed = || async { fixture.registry.lock().await.borrowed_results_for_tests() };
    assert_eq!(borrowed().await, MAX_BORROWED);

    let start = fixture
        .publish_settled(&[("src/peer.rs", "pub fn side() {}\n")])
        .await;
    let (over, kept) = fixture.begin_as("over", "p").await;
    assert_eq!((over, kept), (start, false), "past the cap: the pin only");
    assert_eq!(borrowed().await, MAX_BORROWED);
    fixture.publish_settled(&[("src/low.rs", UPWARD)]).await;
    let runtime = fixture.runtime.clone();
    tokio::task::spawn_blocking(move || runtime.release_past_grace_for_tests(start))
        .await
        .unwrap()
        .unwrap();
    let outcome = fixture
        .turn_as("over", Phase::Grade, "p", Duration::from_secs(60))
        .await;
    assert_eq!(
        outcome,
        json!({"outcome": "not_checked", "reason": "baseline_released"})
    );

    // A session's next begin drops its baseline and with it the result it borrowed, which
    // frees a place.
    let (_, kept) = fixture.begin_as("s0", "p2").await;
    assert!(kept);
    assert_eq!(borrowed().await, MAX_BORROWED);
}

/// A borrowed result evaluated another rules file than the current one: grade takes the pin
/// route, which evaluates both revisions under the current file, while the start is retained.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rules_edit_moves_the_grade_to_the_pin_route() {
    let fixture = InProcess::new(CLEAN).await;
    let (start, borrowed) = fixture.begin_as("s", "p1").await;
    assert!(borrowed);
    let rules = format!("{RULES}[layers.extra]\norder = 3\npaths = [\"src/lib.rs\"]\n");
    fixture
        .publish_settled(&[(".trellis/rules.toml", &rules), ("src/low.rs", UPWARD)])
        .await;
    let (outcome, _) = fixture
        .turn(Phase::Grade, "p1", Duration::from_secs(60))
        .await;
    let pin_route = fixture.pin_route_diff(start).await.unwrap();
    let mut report = trellis::daemon::hook_turn::summarize(&pin_route).unwrap();
    report["repeat"] = json!(false);
    assert_eq!(outcome, json!({"outcome": "checked", "report": report}));
    assert_eq!(outcome["report"]["counts"]["new"], 1, "{outcome}");
}

/// Baselines live in memory with the hook sessions' bounds: the lifecycle owner drops one an
/// hour after its last use.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn turn_baselines_expire_at_the_lifecycle_tick() {
    let fixture = InProcess::new(CLEAN).await;
    let start = Instant::now();
    fixture
        .registry
        .lock()
        .await
        .set_clock_override_for_tests(start);
    fixture.begin("p1").await;
    fixture.begin("p1").await;
    assert_eq!(fixture.registry.lock().await.turn_baselines_for_tests(), 1);
    let tick = |at: Instant| {
        let registry = fixture.registry.clone();
        async move {
            let mut registry = registry.lock().await;
            registry.set_clock_override_for_tests(at);
            registry.advance(at).unwrap();
            registry.turn_baselines_for_tests()
        }
    };
    assert_eq!(
        tick(start + BASELINE_IDLE - Duration::from_secs(1)).await,
        1
    );
    assert_eq!(tick(start + BASELINE_IDLE).await, 0);
    let (outcome, _) = fixture.turn(Phase::Grade, "p1", LONG).await;
    assert_eq!(outcome["reason"], "no_baseline", "{outcome}");
}

/// Holds the worker on a watcher hint until the returned sender is used.
async fn hold_watcher(
    fixture: &InProcess,
) -> (std::sync::mpsc::Sender<()>, tokio::task::JoinHandle<bool>) {
    use notify::{Event, EventKind, event::ModifyKind};
    let (held, holding) = std::sync::mpsc::channel::<()>();
    let (resume, resumed) = std::sync::mpsc::channel::<()>();
    let hint =
        Event::new(EventKind::Modify(ModifyKind::Any)).add_path(fixture.root.join("src/low.rs"));
    let runtime = fixture.runtime.clone();
    let worker = tokio::task::spawn_blocking(move || {
        runtime.hold_worker_with_watch_hint_for_tests(Ok(hint), || {
            held.send(()).unwrap();
            let _ = resumed.recv_timeout(trellis::testing::HANG_BACKSTOP);
        })
    });
    tokio::task::spawn_blocking(move || holding.recv_timeout(trellis::testing::HANG_BACKSTOP))
        .await
        .unwrap()
        .expect("the worker holds the hint");
    (resume, worker)
}

/// A begin drops the previous baseline before it can fail. Without turn IDs, a turn whose
/// begin did not settle must not be graded against the previous turn's start: its grade is
/// `no_baseline`, not the previous turn's deviation.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_begin_leaves_no_baseline_from_the_previous_turn() {
    let fixture = InProcess::new(CLEAN).await;
    fixture.begin_of(None).await;
    let head = fixture.publish(&[("src/low.rs", UPWARD)]).await;
    fixture.runtime.settled_for_tests(Some(head)).await.unwrap();
    let (resume, worker) = hold_watcher(&fixture).await;
    let (outcome, _) = fixture
        .turn_of(Phase::Begin, None, Duration::from_secs(1))
        .await;
    assert_eq!(outcome["reason"], "catching_up", "{outcome}");
    resume.send(()).unwrap();
    assert!(worker.await.unwrap());
    let (outcome, _) = fixture
        .turn_of(Phase::Grade, None, Duration::from_secs(60))
        .await;
    assert_eq!(
        outcome,
        json!({"outcome": "not_checked", "reason": "no_baseline"})
    );
}

/// The Architecture owner's waits for the base and the head draw from one cutoff, which keeps
/// the diff's reserve: with the owner held and neither core built, grade answers `building`
/// before its own deadline rather than spending the reserve on the second wait and timing out.
/// This one runs in real time, with the 1 s reserve as its margin: on a stopped clock, two
/// waits that each took the whole time would look the same as two that share it (#1887).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_base_and_head_waits_share_one_cutoff() {
    let fixture = InProcess::new(CLEAN).await;
    // The pin route: no borrowed start result.
    fixture.begin_pin_only("p1").await;
    // Two more publications, each built: the owner no longer keeps the turn start's core.
    for text in [
        "pub fn run() { let _a = 1; }\n",
        "pub fn run() { let _b = 2; }\n",
    ] {
        let pin = fixture.publish(&[("src/peer.rs", text)]).await;
        fixture.runtime.settled_for_tests(Some(pin)).await.unwrap();
    }
    let hold = OwnerHold::at(&fixture.runtime, "architecture_build_started");
    fixture.publish(&[("src/low.rs", UPWARD)]).await;
    let reached = hold.reached;
    tokio::task::spawn_blocking(move || reached.recv_timeout(trellis::testing::HANG_BACKSTOP))
        .await
        .unwrap()
        .expect("the owner builds the new head");
    // A bound with owner time to spare: 3.75 s for the daemon, of which 2.75 s for the owner.
    let wait = Duration::from_secs(4);
    let (outcome, took) = fixture.turn(Phase::Grade, "p1", wait).await;
    assert_eq!(
        outcome,
        json!({"outcome": "not_checked", "reason": "building"}),
        "{outcome}"
    );
    assert!(took < TurnArgs::daemon_budget(wait), "{took:?}");
    hold.release.send(()).unwrap();
}

/// Part 3 (Q6): Claude Code's `SubagentStart` and `SubagentStop` begin and grade a subagent's
/// own turn, keyed by its `agent_id` whatever the parent's prompt is by then, and the report
/// goes to the subagent. Another subagent and the main agent have no baseline from it. A
/// subagent event without an `agent_id`, or from Codex, is `invalid_input`.
#[test]
fn a_subagent_is_graded_by_its_agent_id() {
    let fixture = Fixture::new(CLEAN);
    let subagent = |event: &str, agent: Option<&str>, prompt: &str, client: &str| {
        let mut input = json!({"session_id": "session-1", "hook_event_name": event,
            "prompt_id": prompt, "agent_type": "builder", "cwd": fixture.root,
            "transcript_path": "/dev/null", "stop_hook_active": false});
        if let Some(agent) = agent {
            input["agent_id"] = json!(agent);
        }
        hook(&fixture.home, &input, &["--client", client])
    };
    silent(&subagent("SubagentStart", Some("agent-1"), "p1", "claude"));
    fixture.edit("src/low.rs", UPWARD);
    let no_baseline = json!({"systemMessage":
        "Trellis: architecture not checked this turn (no turn baseline)."});
    assert_eq!(
        printed(&subagent("SubagentStop", Some("agent-2"), "p1", "claude")),
        no_baseline
    );
    assert_eq!(printed(&fixture.hook("Stop", "p1", &[])), no_baseline);
    // The parent's prompt moved on while the subagent ran: its turn is still its own.
    let report = printed(&subagent("SubagentStop", Some("agent-1"), "p2", "claude"));
    let output = &report["hookSpecificOutput"];
    assert_eq!(output["hookEventName"], "SubagentStop", "{report}");
    let text = output["additionalContext"].as_str().unwrap();
    assert_eq!(rows(text, "new").len(), 1, "{text}");
    assert!(
        rows(text, "new")[0].starts_with("- new: `src/low.rs` (layer `low`) -> `src/high.rs`"),
        "{text}"
    );

    let invalid = json!({"systemMessage":
        "Trellis: architecture not checked this turn (invalid hook input)."});
    assert_eq!(
        printed(&subagent("SubagentStop", None, "p2", "claude")),
        invalid
    );
    assert_eq!(
        printed(&subagent("SubagentStop", Some("agent-1"), "p2", "codex")),
        invalid
    );
}

/// Test 9 (A -> B -> A): a result already reported this turn is not reported again, even after
/// another result came between: silent in report mode, a reminder with `--fail-on new`.
#[test]
fn a_result_seen_earlier_in_the_turn_is_not_reported_again() {
    let fixture = Fixture::new(CLEAN);
    silent(&fixture.hook("UserPromptSubmit", "p1", &[]));
    fixture.edit("src/low.rs", UPWARD);
    let first = printed(&fixture.hook("Stop", "p1", &[]));
    assert!(
        first["hookSpecificOutput"]["additionalContext"].is_string(),
        "{first}"
    );
    fixture.edit("src/peer.rs", CROSS_PEER);
    let second = printed(&fixture.hook("Stop", "p1", &[]));
    assert!(
        second["hookSpecificOutput"]["additionalContext"].is_string(),
        "{second}"
    );
    fixture.edit("src/peer.rs", "pub fn side() {}\n");
    silent(&fixture.hook("Stop", "p1", &[]));
    silent(&fixture.hook("Stop", "p1", &["--client", "codex"]));
    assert_eq!(
        printed(&fixture.hook("Stop", "p1", &["--fail-on", "new"])),
        json!({"systemMessage": "Trellis: 1 new architecture deviation remains this turn."})
    );
}

async fn arrived(reached: std::sync::mpsc::Receiver<()>) {
    tokio::task::spawn_blocking(move || reached.recv_timeout(trellis::testing::HANG_BACKSTOP))
        .await
        .unwrap()
        .expect("hook_turn reached its pause point");
}

/// A grade still in flight when the next turn began does not add its report to that turn's
/// history: with no turn IDs and both turns starting at the same pin, the late grade reports
/// as it would, and the next turn's first grade of the same result still reaches the agent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_late_grade_does_not_suppress_the_next_turns_report() {
    let fixture = InProcess::new(CLEAN).await;
    let start = fixture.begin_of(None).await;
    let (reached, release) = fixture.pause_at("grade_looked_up").await;
    let late = fixture.spawn_turn(Phase::Grade, None, Duration::from_secs(60));
    arrived(reached).await;
    // The next turn begins at the same pin, then the agent edits.
    assert_eq!(fixture.begin_of(None).await, start);
    let head = fixture.publish(&[("src/low.rs", UPWARD)]).await;
    fixture.runtime.settled_for_tests(Some(head)).await.unwrap();
    release.send(()).unwrap();
    let (outcome, _) = late.await.unwrap();
    assert_eq!(outcome["report"]["counts"]["new"], 1, "{outcome}");
    assert_eq!(outcome["report"]["repeat"], false, "{outcome}");
    let (outcome, _) = fixture
        .turn_of(Phase::Grade, None, Duration::from_secs(60))
        .await;
    assert_eq!(outcome["report"]["counts"]["new"], 1, "{outcome}");
    assert_eq!(
        outcome["report"]["repeat"], false,
        "the next turn's first report: {outcome}"
    );
}

/// A begin held past its deadline before it records leaves no baseline: it answers
/// `timeout`, and the turn's grade is `no_baseline`, not a grade from a start the client no
/// longer waited for, nor from the previous turn's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_begin_past_its_deadline_records_nothing() {
    let fixture = InProcess::new(CLEAN).await;
    fixture.begin_of(None).await;
    let (reached, release) = fixture.pause_at("begin_committing").await;
    let deadline = Instant::now() + LONG;
    let clock = StoppedAt::default();
    let begin = fixture.spawn_turn_on("s", Phase::Begin, None, deadline, clock.clone());
    arrived(reached).await;
    // The begin is held here until its deadline has come.
    clock.set(deadline).unwrap();
    release.send(()).unwrap();
    let (outcome, _) = begin.await.unwrap();
    assert_eq!(
        outcome,
        json!({"outcome": "not_checked", "reason": "timeout"})
    );
    let head = fixture.publish(&[("src/low.rs", UPWARD)]).await;
    fixture.runtime.settled_for_tests(Some(head)).await.unwrap();
    let (outcome, _) = fixture
        .turn_of(Phase::Grade, None, Duration::from_secs(60))
        .await;
    assert_eq!(
        outcome,
        json!({"outcome": "not_checked", "reason": "no_baseline"})
    );
}
