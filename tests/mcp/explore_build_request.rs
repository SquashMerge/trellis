#![cfg(feature = "test-support")]
//! Explore asks for the architecture build it needs (#2182).
use crate::explore_catalog::{Checkout, hold_build, section, success};
use crate::mcp_protocol::published_inactive_checkout;
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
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

/// Ask `tool` once at a head without a core and return its answer with the bases of A and of
/// the head at the end. The second read never returns before the answer.
async fn stuck_second_read(
    tool: &str,
    mut arguments: serde_json::Value,
    pinned: bool,
    change: Change,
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
    let before = basis();
    if pinned {
        arguments["expectedBasis"] = before.clone();
    }
    let (entered, reached) = std::sync::mpsc::channel();
    let (build, held) = std::sync::mpsc::channel::<()>();
    let held = std::sync::Mutex::new(held);
    let (waiting, waits) = std::sync::mpsc::channel();
    scheduler.set_architecture_hook_for_tests(Arc::new(move |point| match point {
        "architecture_published_waiting" => {
            let _ = waiting.send(());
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
    let root = checkout.identity.root.clone();
    let rules = root.join(".trellis/rules.toml");
    std::fs::write(&rules, RULES.replace("app", "first")).unwrap();
    let admissions = AtomicUsize::new(0);
    let (stuck, second_read) = std::sync::mpsc::channel();
    let (release_read, held) = std::sync::mpsc::channel::<()>();
    let held = std::sync::Mutex::new(held);
    let mut session = checkout.paused_session().await;
    session.send("tools/call", json!({"name":tool,"arguments":arguments}));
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
        let indexing = runtime.clone();
        tokio::task::spawn_blocking(move || {
            indexing.cli_index(&trellis::indexer::IndexOptions::new(root))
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
    // Only the deadline answers the call: its read is held until the answer is here.
    runtime.advance_mcp_clock_for_tests(trellis::mcp::CALL_DEADLINE);
    session.send("tools/list", json!({}));
    let mut replies = [session.reply(), session.reply()];
    replies.sort_by_key(|reply| reply["id"].as_u64());
    let after = basis();
    drop(release_read);
    drop(build);
    let answer = replies[0]["result"]["structuredContent"].clone();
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
    for (tool, arguments) in [
        ("trellis_explore", references_of("directory", "src")),
        ("trellis_explore", references_of("file", "src/outside.rs")),
        ("trellis_show", show.clone()),
    ] {
        let [answer, before, after] = stuck_second_read(tool, arguments, false, Change::Head).await;
        assert_ne!(before, after);
        assert_eq!(answer["error"]["code"], "building", "{answer}");
        assert_eq!(answer["error"]["retryable"], true, "{answer}");
        assert_eq!(answer["error"]["currentBasis"], after, "{answer}");
        assert!(answer["error"]["progress"].is_object(), "{answer}");
        assert!(answer["workspace"].is_string(), "{answer}");
    }
    let pinned = references_of("directory", "src");
    let [answer, _, after] = stuck_second_read("trellis_explore", pinned, true, Change::Head).await;
    assert_eq!(answer["error"]["code"], "revision_conflict", "{answer}");
    assert_eq!(answer["error"]["currentBasis"], after, "{answer}");
    let [answer, _, after] = stuck_second_read("trellis_show", show, true, Change::Head).await;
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
        )
        .await;
        assert_eq!(before, after);
        assert_eq!(answer["error"]["code"], "building", "{answer}");
        assert_eq!(answer["error"]["currentBasis"], after, "{answer}");
        assert!(answer["error"]["progress"].is_object(), "{answer}");
    }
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
        let [answer, ..] = stuck_second_read("trellis_explore", arguments, false, change).await;
        assert_eq!(answer["error"]["code"], "deadline_exceeded", "{answer}");
    }
}
