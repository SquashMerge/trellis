#![cfg(feature = "test-support")]
//! #1865: Explore reads published cores only, so the worker must build one for a changed rules
//! file at once, not at its next timed step.
use crate::explore_catalog::{Checkout, success};
use notify::{
    Event, EventKind,
    event::{CreateKind, DataChange, ModifyKind, RemoveKind, RenameMode},
};
use serde_json::{Value, json};
use std::{fs, path::Path};
use trellis::{mcp::catalog::ToolSet, testing::wait_until};

/// What changes, how, and the event that reports it: its kind and its paths.
type Change<'a> = (&'a str, &'a dyn Fn(), EventKind, &'a [&'a Path]);

fn layer(name: &str) -> String {
    format!("version = 1\n[layers.{name}]\norder = 1\npaths = [\"src/**\"]\n")
}

/// Create, edit in place, replace and delete, each delivered to the watcher as notify names it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_answers_after_each_rules_file_change_without_timed_work() {
    let checkout = Checkout::with_files(&[
        (
            "Cargo.toml",
            "[package]\nname = \"top\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        ),
        ("src/lib.rs", "pub fn top() {}\n"),
        (
            "probe/Cargo.toml",
            "[package]\nname = \"probe\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[workspace]\n",
        ),
        ("probe/src/lib.rs", "pub fn probe() {}\n"),
    ])
    .await;
    let scheduler = checkout.runtime().await.browser_scheduler().unwrap();
    assert!(scheduler.delay_timed_work_for_tests());
    let root = checkout.identity.root.clone();
    let mut session = checkout.session(ToolSet::Explore);
    // `references` needs the core of exactly the current rules files, or of none.
    // A slow build can outlast one call, and the call asks for none: the test asks again.
    let mut explore = || {
        let mut answer = Value::Null;
        wait_until("a core of the current rules files", || {
            answer = session.explore(json!({"schemaVersion":1,"kind":"file",
                "target":"src/lib.rs","aspects":["references"]}));
            answer["error"]["code"] != "building"
        });
        answer
    };
    let first = explore();
    success(&first);
    let changed = |what: &str, change: &dyn Fn(), kind: EventKind, paths: &[&Path]| {
        // No step is running that could see the change without the event.
        wait_until("the worker asleep without timed work", || {
            scheduler
                .worker_asleep_until_for_tests()
                .is_some_and(|deadline| {
                    deadline.is_none_or(|at| {
                        at > std::time::Instant::now() + trellis::testing::HANG_BACKSTOP
                    })
                })
        });
        change();
        let event = paths
            .iter()
            .fold(Event::new(kind), |event, path| event.add_path(path.into()));
        assert!(scheduler.submit_watch_event_for_tests(Ok(event)), "{what}");
    };
    let answered = |what: &str, answer: Value| {
        success(&answer);
        assert_eq!(
            answer["basis"], first["basis"],
            "{what}: a rules file is not captured"
        );
    };
    for dir in [root.join(".trellis"), root.join("probe/.trellis")] {
        let rules = dir.join("rules.toml");
        let new = dir.join("rules.toml.new");
        fs::create_dir_all(&dir).unwrap();
        let steps: [Change<'_>; 4] = [
            (
                "create",
                &|| fs::write(&rules, layer("one")).unwrap(),
                EventKind::Create(CreateKind::File),
                &[&rules],
            ),
            (
                "edit",
                &|| fs::write(&rules, layer("two")).unwrap(),
                EventKind::Modify(ModifyKind::Data(DataChange::Content)),
                &[&rules],
            ),
            (
                "replace",
                &|| {
                    fs::write(&new, layer("three")).unwrap();
                    fs::rename(&new, &rules).unwrap();
                },
                EventKind::Modify(ModifyKind::Name(RenameMode::Both)),
                &[&new, &rules],
            ),
            (
                "delete",
                &|| fs::remove_file(&rules).unwrap(),
                EventKind::Remove(RemoveKind::File),
                &[&rules],
            ),
        ];
        for (what, change, kind, paths) in steps {
            changed(what, change, kind, paths);
            answered(&format!("{what} {}", rules.display()), explore());
        }
    }
}
