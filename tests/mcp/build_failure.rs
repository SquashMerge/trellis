#![cfg(feature = "test-support")]
//! #1877: an architecture build that failed, as Explore and `trellis_show` answer
//! it: retryable when the daemon will try the build again by itself, and only then.
use crate::explore_catalog::Checkout;
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_build_is_retryable_in_explore_and_show_while_it_may_pass() {
    let checkout = Checkout::with_files(&[
        (
            "Cargo.toml",
            "[package]\nname = \"srv\"\nversion = \"0.1.0\"\n",
        ),
        ("src/lib.rs", "mod outside;\n"),
        ("src/outside.rs", "pub fn outside() {}\n"),
        (
            ".trellis/rules.toml",
            "version = 1\n[layers.first]\norder = 1\npaths = [\"src/**\"]\n",
        ),
    ])
    .await;
    let scheduler = checkout.runtime().await.browser_scheduler().unwrap();
    scheduler.architecture_hint();
    tokio::task::block_in_place(|| scheduler.await_architecture_idle_for_tests());
    let mut session = checkout.session();
    let mut ask = || {
        [
            (
                "trellis_explore",
                json!({"schemaVersion":1,"kind":"file","target":"src/outside.rs",
                    "aspects":["rules"]}),
            ),
            (
                "trellis_explore",
                json!({"schemaVersion":1,"kind":"directory","target":"src",
                    "aspects":["structure"]}),
            ),
            (
                "trellis_show",
                json!({"schemaVersion":1,"target":"outside::outside"}),
            ),
        ]
        .map(|(name, arguments)| (name, session.ask(name, arguments)))
    };
    for (_, answer) in ask() {
        assert!(answer.get("error").is_none(), "{answer}");
    }
    let rules = checkout.identity.root.join(".trellis/rules.toml");
    // New rules need a core of their own, whose build fails as the caller arranged. Their import
    // mapping differs too, so that no earlier core answers for a directory's structure.
    let fail_build_of = |layer: &str| {
        let builds = scheduler.architecture_builds_for_tests();
        let text = format!(
            "version = 1\n[[specifiers]]\nprefix = \"{layer}:\"\ndir = \"src\"\nsuffix = \".js\"\n\
             [layers.{layer}]\norder = 1\npaths = [\"src/**\"]\n"
        );
        std::fs::write(&rules, text).unwrap();
        scheduler.architecture_hint();
        tokio::task::block_in_place(|| {
            trellis::testing::wait_until("the build to fail", || {
                scheduler.await_architecture_idle_for_tests();
                scheduler.architecture_builds_for_tests() > builds
            });
            scheduler.await_architecture_idle_for_tests();
        });
    };

    // A build that repeats its failure for the same head and rules.
    scheduler.set_architecture_fault_for_tests("every", "bounded_work: a test bound".into());
    fail_build_of("repeating");
    let repeating = ask();
    for (name, answer) in &repeating {
        assert_eq!(answer["error"]["code"], "bounded_work", "{name}: {answer}");
        assert_eq!(answer["error"]["retryable"], false, "{name}: {answer}");
    }
    // #1939, #2134: what is only a declaration needs no core, so it answers without a kind.
    let mut other = checkout.session();
    let key = json!({"schemaVersion":1,"target":"src/outside.rs::outside"});
    let absent = json!({"schemaVersion":1,"target":"nosuchname"});
    let mut declared = || {
        let answer = other.explore(key.clone());
        assert_eq!(answer["data"]["resolved"]["kind"], "symbol", "{answer}");
        // The name of a module and its function answers both.
        let answer = other.explore(json!({"schemaVersion":1,"target":"outside"}));
        assert_eq!(answer["data"]["page"]["total"], 2, "{answer}");
        let answer = other.explore(absent.clone());
        assert_eq!(answer["error"]["code"], "bounded_work", "{answer}");
    };
    declared();

    // The same when the build publishes a core of which only the rules' part failed.
    scheduler.set_architecture_fault_for_tests("apps", "bounded_work: a test bound".into());
    fail_build_of("partly");
    declared();

    // A panic is a failure that may pass, and it is published without quick retries.
    let panics = Arc::new(AtomicBool::new(true));
    let injected = panics.clone();
    scheduler.set_architecture_hook_for_tests(Arc::new(move |point| {
        if point == "resolving" && injected.swap(false, Ordering::AcqRel) {
            panic!("injected build panic");
        }
    }));
    fail_build_of("passing");
    assert!(!panics.load(Ordering::Acquire));
    let passing = ask();
    for (name, answer) in &passing {
        let error = &answer["error"];
        assert_eq!(error["code"], "store_unavailable", "{name}: {answer}");
        assert_eq!(error["retryable"], true, "{name}: {answer}");
        let message = error["message"].as_str().unwrap();
        assert!(message.contains("will be tried again"), "{message}");
    }
    // Any other failure stays one, also for a declaration's key.
    let answer = other.explore(key.clone());
    assert_eq!(answer["error"]["code"], "store_unavailable", "{answer}");
    assert_eq!(answer["error"]["retryable"], true, "{answer}");
    let answers: Vec<(&str, Value)> = repeating.into_iter().chain(passing).collect();
    crate::show::matches_both_schemas(&answers);
}
