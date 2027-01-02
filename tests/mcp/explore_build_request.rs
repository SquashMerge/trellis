#![cfg(feature = "test-support")]
//! Explore asks for the architecture build it needs (#2182).
use crate::explore_catalog::{Checkout, hold_build, section, success};
use crate::mcp_protocol::published_inactive_checkout;
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A build that outlasts the calls that need it, each slow to be admitted: a call answers
/// `building` with the build's progress from its one read, and the overview waits for nothing.
/// The build goes on after them, and answers later calls without another.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_build_longer_than_the_wait_goes_on_and_answers_later_calls() {
    let temp = tempfile::tempdir().unwrap();
    let (identity, topology) = published_inactive_checkout(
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
    let scheduler = runtime.browser_scheduler().unwrap();
    let (reached, build) = hold_build(&scheduler);
    let admissions = Arc::new(AtomicUsize::new(0));
    let counted = admissions.clone();
    let clock = Arc::downgrade(&runtime);
    runtime.set_mcp_admitted_gate_for_tests(Arc::new(move || {
        counted.fetch_add(1, Ordering::AcqRel);
        clock
            .upgrade()
            .unwrap()
            .advance_mcp_clock_for_tests(Duration::from_millis(1500));
    }));
    // The rest of a call's wait passes at once, but not its answer reserve.
    let clock = Arc::downgrade(&runtime);
    runtime.set_mcp_building_gate_for_tests(Arc::new(move || {
        clock
            .upgrade()
            .unwrap()
            .advance_mcp_clock_for_tests(Duration::from_millis(2500));
    }));
    let clock = runtime.clone();
    let mut session = checkout.hooked(trellis::mcp::TransportHooksForTests {
        paused_clock_for_tests: Some(Arc::new(move || clock.mcp_call_clock_now_for_tests())),
        ..Default::default()
    });
    let overview = json!({"schemaVersion":1,"target":".","kind":"workspace"});
    let apps = |answer: &serde_json::Value| {
        success(answer);
        section(answer, "declaration")["meta"]["workspace"]["apps"]["state"].clone()
    };
    let calls = [
        (
            "trellis_explore",
            json!({"schemaVersion":1,"target":"src","kind":"directory","aspects":["references"]}),
        ),
        (
            "trellis_show",
            json!({"schemaVersion":1,"target":"outside::outside"}),
        ),
    ];

    // The overview asks first, and the build it asked for is the one the others wait for.
    assert_eq!(apps(&session.explore(overview.clone())), "building");
    reached
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .unwrap();
    assert_eq!(admissions.load(Ordering::Acquire), 1);
    for (index, (tool, arguments)) in calls.iter().enumerate() {
        let answer = session.ask(tool, arguments.clone());
        assert_eq!(answer["error"]["code"], "building", "{answer}");
        assert_eq!(answer["error"]["retryable"], true, "{answer}");
        assert!(answer["error"]["progress"].is_object(), "{answer}");
        assert!(answer["error"]["currentBasis"].is_object(), "{answer}");
        // #1329: the answer needed no second read.
        assert_eq!(admissions.load(Ordering::Acquire), index + 2, "{tool}");
    }

    drop(build);
    let owner = scheduler.clone();
    tokio::task::spawn_blocking(move || owner.await_architecture_idle_for_tests())
        .await
        .unwrap();
    assert_eq!(apps(&session.explore(overview)), "ready");
    for (tool, arguments) in calls {
        let answer = session.ask(tool, arguments);
        assert!(answer.get("error").is_none(), "{answer}");
    }
    assert_eq!(scheduler.architecture_builds_for_tests(), 1);
}

const RULES: &str = "version = 1\n[layers.app]\norder = 1\npaths = [\"src/**\"]\n";

fn files() -> [(&'static str, &'static str); 4] {
    [
        (
            "Cargo.toml",
            "[package]\nname = \"srv\"\nversion = \"0.1.0\"\n",
        ),
        ("src/lib.rs", "mod outside;\n"),
        ("src/outside.rs", "pub fn outside() {}\n"),
        (".trellis/rules.toml", RULES),
    ]
}

/// The crate with its first head without a core: the startup that would build it is held.
async fn unbuilt() -> (Checkout, std::sync::mpsc::Sender<()>) {
    let temp = tempfile::tempdir().unwrap();
    let (identity, topology) = published_inactive_checkout(temp.path(), &files());
    Checkout::held(temp, identity, topology).await
}

/// Each kind of question that needs the build asks for it by itself, the overview without a
/// wait, and the build goes on after its answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_question_that_needs_the_build_asks_for_it_first() {
    for (tool, arguments) in [
        (
            "trellis_explore",
            json!({"schemaVersion":1,"target":"src","kind":"directory","aspects":["references"]}),
        ),
        (
            "trellis_show",
            json!({"schemaVersion":1,"target":"outside::outside"}),
        ),
        (
            "trellis_explore",
            json!({"schemaVersion":1,"target":".","kind":"workspace"}),
        ),
    ] {
        let (checkout, _release) = unbuilt().await;
        let runtime = checkout.runtime().await;
        let scheduler = runtime.browser_scheduler().unwrap();
        let (reached, build) = hold_build(&scheduler);
        // No time is left to wait, so the answer is the first thing the owner says.
        let clock = Arc::downgrade(&runtime);
        runtime.set_mcp_building_gate_for_tests(Arc::new(move || {
            clock
                .upgrade()
                .unwrap()
                .advance_mcp_clock_for_tests(Duration::from_millis(4500));
        }));
        let mut session = checkout.paused_session().await;
        let answer = session.ask(tool, arguments.clone());
        if arguments["kind"] == "workspace" {
            let meta = &section(&answer, "declaration")["meta"];
            assert_eq!(meta["workspace"]["apps"]["state"], "building", "{answer}");
        } else {
            assert_eq!(answer["error"]["code"], "building", "{answer}");
        }
        reached
            .recv_timeout(trellis::testing::HANG_BACKSTOP)
            .unwrap_or_else(|_| panic!("no build of {arguments}"));
        drop(build);
    }
}

/// The owner's turn ends without a result while the call waits for it. The first call to see that
/// is told to retry, as one that finds the failure published is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wait_that_fails_can_be_retried() {
    for (tool, arguments) in [
        ("trellis_explore", references_of("directory", "src")),
        (
            "trellis_show",
            json!({"schemaVersion":1,"target":"outside::outside"}),
        ),
    ] {
        let (checkout, _release) = unbuilt().await;
        let runtime = checkout.runtime().await;
        let scheduler = runtime.browser_scheduler().unwrap();
        scheduler.set_architecture_hook_for_tests(Arc::new(|point| {
            assert_ne!(point, "architecture_step_admitted", "a test's panic");
        }));
        let mut session = checkout.paused_session().await;
        let answer = session.ask(tool, arguments.clone());
        assert_eq!(answer["error"]["code"], "store_unavailable", "{answer}");
        assert_eq!(answer["error"]["retryable"], true, "{answer}");
        assert_eq!(
            answer["error"]["message"],
            "The architecture build failed and will be tried again; retry later"
        );
        scheduler.set_architecture_hook_for_tests(Arc::new(|_| {}));
        let answer = session.ask(tool, arguments);
        assert!(answer.get("error").is_none(), "{answer}");
    }
}

/// The rules file is edited, and the owner builds for it, between the overview's capture of the
/// old one and its lookup: the overview reads again instead of reporting a build that is not
/// coming.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_overview_of_replaced_rules_reads_the_new_ones() {
    use trellis::mcp::explore::Stage;
    let (checkout, _release) = unbuilt().await;
    let runtime = checkout.runtime().await;
    let scheduler = runtime.browser_scheduler().unwrap();
    let (reached, build) = hold_build(&scheduler);
    let reached = std::sync::Mutex::new(reached);
    let captures = Arc::new(AtomicUsize::new(0));
    let seen = captures.clone();
    let owner = scheduler.clone();
    let rules = checkout.identity.root.join(".trellis/rules.toml");
    let mut hooks = crate::mcp_protocol::paused_clock_hooks(&runtime);
    hooks.explore = Some(Arc::new(move |stage| {
        if stage == Stage::Captured && seen.fetch_add(1, Ordering::AcqRel) == 0 {
            std::fs::write(&rules, RULES.replace("app", "other")).unwrap();
            owner.architecture_hint();
            let reached = reached.lock().unwrap();
            reached
                .recv_timeout(trellis::testing::HANG_BACKSTOP)
                .unwrap();
        }
    }));
    let mut session = checkout.hooked(hooks);
    let answer = session.explore(json!({"schemaVersion":1,"target":".","kind":"workspace"}));
    let meta = &section(&answer, "declaration")["meta"];
    assert_eq!(meta["workspace"]["apps"]["state"], "building", "{answer}");
    assert_eq!(captures.load(Ordering::Acquire), 2);
    drop(build);
}

/// What changes while a call waits for the build of the head A, before its second read, which
/// is still stuck when the call's deadline comes.
#[derive(Clone, Copy, PartialEq)]
enum Change {
    /// A new revision is published, and its build runs.
    Head,
    /// The same, but the build has finished.
    HeadBuilt,
    /// A's build finishes. Only during the second read is the rules file edited, and the build
    /// for it runs.
    RulesInTheSecondRead,
    /// A's build finishes, and nothing changes.
    Nothing,
}

/// What else is so when the deadline comes.
#[derive(Clone, Copy, PartialEq)]
enum AtDeadline {
    Quiet,
    /// Another call holds the owner's lock.
    OwnerBusy,
    /// Another directory took the checkout's place.
    RootReplaced,
    /// The call was cancelled, so only the next request is answered.
    Cancelled,
}

/// Ask `tool` once at a head without a core and return its answer with the bases of A and of
/// the head at the end. The second read never returns before the answer. A
/// `workspace` among the arguments stands for the checkout's own path.
async fn stuck_second_read(
    tool: &str,
    mut arguments: serde_json::Value,
    pinned: bool,
    change: Change,
    at_deadline: AtDeadline,
) -> [serde_json::Value; 3] {
    let checkout = Checkout::with_files(&files()).await;
    let runtime = checkout.runtime().await;
    let scheduler = runtime.browser_scheduler().unwrap();
    let basis = || {
        let pin = runtime.evidence_response().unwrap().0.status().unwrap();
        let pin = pin.revision;
        json!({"indexGeneration":pin.index_generation.to_string(),
            "indexRevision":pin.index_revision})
    };
    let root = checkout.identity.root.clone();
    if arguments.get("workspace").is_some() {
        // Only a Git checkout can be selected.
        crate::mcp_protocol::git_selection(&root, &["init", "--quiet"]);
        arguments["workspace"] = json!(root);
    }
    let before = basis();
    if pinned {
        arguments["expectedBasis"] = before.clone();
    }
    let (entered, reached) = std::sync::mpsc::channel();
    let (build, held) = std::sync::mpsc::channel::<()>();
    let held = std::sync::Mutex::new(held);
    let (waiting, waits) = std::sync::mpsc::channel();
    // The hook runs under the owner's lock.
    let hold_lock = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let holds = hold_lock.clone();
    let (release_lock, locked) = std::sync::mpsc::channel::<()>();
    let locked = std::sync::Mutex::new(locked);
    scheduler.set_architecture_hook_for_tests(Arc::new(move |point| match point {
        "architecture_published_waiting" => {
            let _ = waiting.send(());
            if holds.load(Ordering::Acquire) {
                let _ = locked
                    .lock()
                    .unwrap()
                    .recv_timeout(trellis::testing::HANG_BACKSTOP);
            }
        }
        "architecture_apps" => {
            let _ = entered.send(());
            let _ = held
                .lock()
                .unwrap()
                .recv_timeout(trellis::testing::HANG_BACKSTOP);
        }
        _ => {}
    }));
    // The published core is of other rules than these.
    let rules = root.join(".trellis/rules.toml");
    std::fs::write(&rules, RULES.replace("app", "first")).unwrap();
    let admissions = AtomicUsize::new(0);
    let (stuck, second_read) = std::sync::mpsc::channel();
    let (release_read, held) = std::sync::mpsc::channel::<()>();
    let held = std::sync::Mutex::new(held);
    let mut session = checkout.paused_session().await;
    let call = session.send("tools/call", json!({"name":tool,"arguments":arguments}));
    // The call's first read has ended, and A's build is held.
    for signal in [&waits, &reached] {
        signal
            .recv_timeout(trellis::testing::HANG_BACKSTOP)
            .unwrap();
    }
    runtime.set_mcp_admitted_gate_for_tests(Arc::new(move || {
        if admissions.fetch_add(1, Ordering::AcqRel) == 0 {
            let _ = stuck.send(());
            let _ = held
                .lock()
                .unwrap()
                .recv_timeout(trellis::testing::HANG_BACKSTOP);
        }
    }));
    if matches!(change, Change::Head | Change::HeadBuilt) {
        std::fs::write(root.join("src/new.rs"), "pub fn new() {}\n").unwrap();
        let (indexing, indexed) = (runtime.clone(), root.clone());
        tokio::task::spawn_blocking(move || {
            indexing.cli_index(&trellis::indexer::IndexOptions::new(indexed))
        })
        .await
        .unwrap()
        .unwrap();
        scheduler.architecture_hint();
        build.send(()).unwrap();
        reached
            .recv_timeout(trellis::testing::HANG_BACKSTOP)
            .unwrap();
        second_read
            .recv_timeout(trellis::testing::HANG_BACKSTOP)
            .unwrap();
    } else {
        build.send(()).unwrap();
        second_read
            .recv_timeout(trellis::testing::HANG_BACKSTOP)
            .unwrap();
        if change == Change::RulesInTheSecondRead {
            std::fs::write(&rules, RULES.replace("app", "other")).unwrap();
            scheduler.architecture_hint();
            reached
                .recv_timeout(trellis::testing::HANG_BACKSTOP)
                .unwrap();
        }
    }
    let build = (change != Change::HeadBuilt).then_some(build);
    if build.is_none() {
        let owner = scheduler.clone();
        tokio::task::spawn_blocking(move || owner.await_architecture_idle_for_tests())
            .await
            .unwrap();
    }
    let after = basis();
    let mut other = checkout.paused_session().await;
    let moved = root.with_extension("moved");
    match at_deadline {
        AtDeadline::Quiet => {}
        AtDeadline::OwnerBusy => {
            while waits.try_recv().is_ok() {}
            hold_lock.store(true, Ordering::Release);
            let arguments = references_of("directory", "src");
            let params = json!({"name":"trellis_explore","arguments":arguments});
            other.send("tools/call", params);
            waits.recv_timeout(trellis::testing::HANG_BACKSTOP).unwrap();
        }
        AtDeadline::RootReplaced => {
            std::fs::rename(&root, &moved).unwrap();
            std::fs::create_dir(&root).unwrap();
        }
        AtDeadline::Cancelled => {
            session.cancel(call);
            // Its reply shows that the cancel before it was read.
            session.request("tools/list", json!({}));
        }
    }
    // Only the deadline answers the call: its read is held until the answer is here.
    runtime.advance_mcp_clock_for_tests(trellis::mcp::CALL_DEADLINE);
    let list = session.send("tools/list", json!({}));
    let mut answer = json!(null);
    loop {
        let reply = session.reply();
        if reply["id"] == list {
            if at_deadline == AtDeadline::Cancelled || !answer.is_null() {
                break;
            }
        } else {
            assert_eq!(reply["id"], call);
            answer = reply["result"]["structuredContent"].clone();
            break;
        }
    }
    if at_deadline == AtDeadline::RootReplaced {
        std::fs::remove_dir(&root).unwrap();
        std::fs::rename(&moved, &root).unwrap();
    }
    hold_lock.store(false, Ordering::Release);
    drop(release_lock);
    drop(release_read);
    drop(build);
    [answer, before, after]
}

fn references_of(kind: &str, target: &str) -> serde_json::Value {
    json!({"schemaVersion":1,"target":target,"kind":kind,"aspects":["references"]})
}

/// The index moved on while the call waited, and the second read is not finished at the
/// deadline: a call that certainly needs the new head's build answers `building`, with that
/// head's basis and progress, or its stale pin.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stuck_second_read_of_a_moved_head_answers_its_build() {
    let show = json!({"schemaVersion":1,"target":"outside::outside"});
    let mut selected = references_of("directory", "src");
    selected["workspace"] = json!("its own");
    for (tool, arguments) in [
        ("trellis_explore", references_of("directory", "src")),
        ("trellis_explore", references_of("file", "src/outside.rs")),
        ("trellis_explore", selected),
        ("trellis_show", show.clone()),
    ] {
        let [answer, before, after] =
            stuck_second_read(tool, arguments, false, Change::Head, AtDeadline::Quiet).await;
        assert_ne!(before, after);
        assert_eq!(answer["error"]["code"], "building", "{answer}");
        assert_eq!(answer["error"]["retryable"], true, "{answer}");
        assert_eq!(answer["error"]["currentBasis"], after, "{answer}");
        assert!(answer["error"]["progress"].is_object(), "{answer}");
        assert!(answer["workspace"].is_string(), "{answer}");
    }
    let pinned = references_of("directory", "src");
    let [answer, _, after] = stuck_second_read(
        "trellis_explore",
        pinned,
        true,
        Change::Head,
        AtDeadline::Quiet,
    )
    .await;
    assert_eq!(answer["error"]["code"], "revision_conflict", "{answer}");
    assert_eq!(answer["error"]["currentBasis"], after, "{answer}");
    let [answer, _, after] =
        stuck_second_read("trellis_show", show, true, Change::Head, AtDeadline::Quiet).await;
    assert_eq!(answer["data"]["outcome"], "stale", "{answer}");
    assert_eq!(answer["evidenceBasis"], after, "{answer}");
}

/// The first change can also come during the second read.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_change_during_the_stuck_second_read_answers_its_build() {
    let change = Change::RulesInTheSecondRead;
    for pinned in [false, true] {
        let [answer, before, after] = stuck_second_read(
            "trellis_explore",
            references_of("directory", "src"),
            pinned,
            change,
            AtDeadline::Quiet,
        )
        .await;
        assert_eq!(before, after);
        assert_eq!(answer["error"]["code"], "building", "{answer}");
        assert_eq!(answer["error"]["currentBasis"], after, "{answer}");
        assert!(answer["error"]["progress"].is_object(), "{answer}");
    }
}

/// The second read has finished, but its answer is sent too late. The rules changed in between:
/// that read needed no build of them, so the call is `deadline_exceeded`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_late_answer_of_a_finished_read_asks_for_nothing() {
    let (checkout, _release) = unbuilt().await;
    let runtime = checkout.runtime().await;
    let scheduler = runtime.browser_scheduler().unwrap();
    let (waiting, waits) = std::sync::mpsc::channel();
    scheduler.set_architecture_hook_for_tests(Arc::new(move |point| {
        if point == "architecture_published_waiting" {
            let _ = waiting.send(());
        }
    }));
    let mut hooks = crate::mcp_protocol::paused_clock_hooks(&runtime);
    let (owner, clock) = (scheduler.clone(), runtime.clone());
    let rules = checkout.identity.root.join(".trellis/rules.toml");
    // The other rules' build is held past the answer, so it could be named in it.
    let (finish, held) = std::sync::mpsc::channel::<()>();
    let held = Arc::new(Mutex::new(held));
    hooks.send_decision = Some(Arc::new(move |_| {
        let (entered, reached) = std::sync::mpsc::channel();
        let held = held.clone();
        owner.set_architecture_hook_for_tests(Arc::new(move |point| {
            if point == "architecture_build_started" {
                let _ = entered.send(());
                let _ = held.lock().unwrap().recv();
            }
        }));
        std::fs::write(&rules, RULES.replace("app", "other")).unwrap();
        owner.architecture_hint();
        reached
            .recv_timeout(trellis::testing::HANG_BACKSTOP)
            .unwrap();
        clock.advance_mcp_clock_for_tests(trellis::mcp::CALL_DEADLINE);
    }));
    let mut session = checkout.hooked(hooks);
    let answer = session.explore(references_of("directory", "src"));
    waits.try_recv().expect("the call waited for the build");
    assert_eq!(answer["error"]["code"], "deadline_exceeded", "{answer}");
    drop(finish);
}

/// What only the read can settle stays `deadline_exceeded`: a build that has finished, an
/// unchanged head, and a plain name that may need no build.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stuck_second_read_without_a_build_to_wait_for_is_deadline_exceeded() {
    let directory = references_of("directory", "src");
    let name = json!({"schemaVersion":1,"target":"src/outside.rs"});
    for (arguments, change) in [
        (directory.clone(), Change::HeadBuilt),
        (directory, Change::Nothing),
        (name, Change::Head),
    ] {
        let [answer, ..] = stuck_second_read(
            "trellis_explore",
            arguments,
            false,
            change,
            AtDeadline::Quiet,
        )
        .await;
        assert_eq!(answer["error"]["code"], "deadline_exceeded", "{answer}");
        // #2135: whether the build the call waited for is still the one it needs.
        let message = answer["error"]["message"].as_str().unwrap();
        let ended = message.contains("has ended") && answer["error"]["retryable"] == true;
        assert_eq!(ended, change == Change::Nothing, "{answer}");
    }
}

/// The deadline's answer waits for nothing: with the owner's lock held it is
/// `deadline_exceeded`, and the connection goes on. So it is when the checkout's place was
/// taken, and a cancelled call gets no answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stuck_second_read_settles_nothing_without_the_owner_or_the_checkout() {
    let directory = references_of("directory", "src");
    let mut selected = directory.clone();
    selected["workspace"] = json!("its own");
    for (arguments, at_deadline) in [
        (directory.clone(), AtDeadline::OwnerBusy),
        (directory.clone(), AtDeadline::RootReplaced),
        (selected, AtDeadline::RootReplaced),
        (directory, AtDeadline::Cancelled),
    ] {
        let [answer, ..] = stuck_second_read(
            "trellis_explore",
            arguments,
            false,
            Change::Head,
            at_deadline,
        )
        .await;
        if at_deadline == AtDeadline::Cancelled {
            assert!(answer.is_null(), "{answer}");
        } else {
            assert_eq!(answer["error"]["code"], "deadline_exceeded", "{answer}");
        }
    }
}
