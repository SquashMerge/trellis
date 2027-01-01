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
