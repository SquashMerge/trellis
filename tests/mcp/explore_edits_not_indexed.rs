#![cfg(feature = "test-support")]
//! #2046: an Explore answer warns when the files on disk still have to be compared with the
//! index it read.
use crate::explore_catalog::{Checkout, Session, codes, section, success};
use notify::{Event, EventKind, event::ModifyKind};
use serde_json::{Value, json};
use std::fs;

const FILES: &[(&str, &str)] = &[
    (
        "a.js",
        "export function held() {}\nexport function calls() { held(); }\n",
    ),
    ("b.js", "export function held() {}\n"),
];

/// One answer of every kind: with one section, with several, without `callers`, without a
/// section, about the workspace, and about a file that isn't indexed.
fn questions() -> [Value; 6] {
    [
        json!({"kind":"symbol","target":"a.js::held","aspects":["callers"]}),
        json!({"kind":"symbol","target":"a.js::held","aspects":["callers","declaration"]}),
        json!({"kind":"file","target":"a.js","aspects":["source"]}),
        json!({"kind":"symbol","target":"held"}),
        json!({"kind":"workspace","target":"."}),
        json!({"kind":"file","target":"new.js","aspects":["rules"]}),
    ]
}

fn ask(session: &mut Session, detail: &str, mut question: Value) -> Value {
    question["schemaVersion"] = json!(1);
    question["detail"] = json!(detail);
    session.explore(question)
}

/// Every kind of answer has the warning, or none has.
fn assert_warned(session: &mut Session, expected: bool) {
    for detail in ["compact", "full"] {
        for question in questions() {
            let answer = ask(session, detail, question);
            success(&answer);
            let mut warnings = answer["warnings"].as_array().cloned().unwrap_or_default();
            warnings.retain(|warning| warning["code"] == "editsNotIndexed");
            let warning = if detail == "compact" {
                json!({"code":"editsNotIndexed"})
            } else {
                json!({"code":"editsNotIndexed","provenanceId":null,"message":
                    "The index this answer read may not reflect files on disk. Trellis had not \
                     finished checking them when it started the read."})
            };
            let expected = if expected { vec![warning] } else { vec![] };
            assert_eq!(warnings, expected, "{answer:#}");
            // It is the answer's, never a section's.
            for section in answer["data"]["sections"].as_array().into_iter().flatten() {
                assert!(!codes(&section["meta"]["labels"]).contains(&"editsNotIndexed"));
            }
        }
    }
}

/// A reported change that waits for the worker is in the warning, until a comparison with the
/// disk has covered it, also one that finds nothing changed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_waiting_change_is_in_the_warning_until_it_is_compared() {
    let checkout = Checkout::with_files(FILES).await;
    let runtime = checkout.runtime().await;
    let scheduler = runtime.browser_scheduler().unwrap();
    assert!(scheduler.delay_timed_work_for_tests());
    let mut session = checkout.session();
    assert_warned(&mut session, false);
    let path = checkout.identity.root.join("a.js");
    let submit = {
        let (scheduler, path) = (scheduler.clone(), path.clone());
        move || {
            let event = Event::new(EventKind::Modify(ModifyKind::Any)).add_path(path);
            assert!(scheduler.submit_watch_event_for_tests(Ok(event)));
        }
    };
    let worker = scheduler.hold_worker_for_tests();
    // The limits the contract names: an edit that wasn't reported, or that was reported only
    // after Trellis looked.
    fs::write(&path, format!("{}\n", FILES[0].1)).unwrap();
    assert_warned(&mut session, false);
    runtime.set_evidence_sampled_hook_for_tests(submit);
    let first = ask(&mut session, "compact", questions()[0].clone());
    success(&first);
    assert!(!codes(&first).contains(&"editsNotIndexed"), "{first:#}");
    assert_warned(&mut session, true);
    let waiting = ask(&mut session, "compact", questions()[0].clone());
    assert_eq!(waiting["catchingUp"], true, "{waiting:#}");
    assert_eq!(waiting["basis"], first["basis"]);
    // Evidence and counts are those of an answer without the warning.
    assert_eq!(section(&waiting, "callers"), section(&first, "callers"));
    drop(worker);
    trellis::testing::wait_until("the change compared", || {
        !scheduler.checkout_watch_pending()
    });
    checkout.built().await;
    assert_warned(&mut session, false);
    let after = ask(&mut session, "compact", questions()[0].clone());
    assert_ne!(after["basis"], first["basis"], "the edit is indexed");
}

/// An index from before a start is served while the first comparison is still due.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_index_from_before_a_start_has_the_warning() {
    let temp = tempfile::tempdir().unwrap();
    let (identity, topology) = crate::mcp_protocol::published_inactive_checkout(temp.path(), FILES);
    let (checkout, release) = Checkout::held(temp, identity, topology).await;
    let mut session = checkout.session();
    let question = json!({"kind":"file","target":"a.js","aspects":["source"]});
    let held = ask(&mut session, "compact", question.clone());
    success(&held);
    assert!(codes(&held).contains(&"editsNotIndexed"), "{held:#}");
    drop(release);
    checkout
        .runtime()
        .await
        .settled_for_tests(None)
        .await
        .unwrap();
    let ready = ask(&mut session, "compact", question);
    success(&ready);
    assert!(!codes(&ready).contains(&"editsNotIndexed"), "{ready:#}");
}

/// An import alone doesn't cause the warning, and a change reported while it runs does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_a_change_during_an_import_is_in_the_warning() {
    let temp = tempfile::tempdir().unwrap();
    let files = crate::explore_uses::FILES;
    let (identity, topology) = crate::mcp_protocol::published_inactive_checkout(temp.path(), files);
    let index_db = topology.index_db(&identity);
    let checkout = Checkout::published(temp, identity, topology).await;
    let root = checkout.identity.root.clone();
    let captured = crate::explore_uses::captured("pyrefly");
    let (descriptor, descriptor_sha256) =
        crate::explore_uses::write_batch(&index_db, &root, "pyrefly", captured);
    let options = trellis::store::requests::SemanticImportOptions {
        version: 2,
        descriptor: descriptor.display().to_string(),
        descriptor_sha256,
    };
    let runtime = checkout.runtime().await;
    let scheduler = runtime.browser_scheduler().unwrap();
    assert!(scheduler.delay_timed_work_for_tests());
    let (entered, running) = std::sync::mpsc::channel();
    let (release, held) = std::sync::mpsc::channel::<()>();
    runtime.set_after_claim_hook_for_tests(move || {
        entered.send(()).unwrap();
        let _ = held.recv();
    });
    let importing = runtime.clone();
    let import = tokio::task::spawn_blocking(move || importing.cli_semantic_import(&options));
    running
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .unwrap();
    let mut session = checkout.session();
    let question = json!({"kind":"symbol","target":"rates.py::flat","aspects":["callers"]});
    let mut warned = || {
        let answer = ask(&mut session, "compact", question.clone());
        success(&answer);
        let warned = codes(&answer).contains(&"editsNotIndexed");
        (warned, answer["catchingUp"] == true)
    };
    assert_eq!(warned(), (false, true), "the import alone");
    let event = Event::new(EventKind::Modify(ModifyKind::Any)).add_path(root.join("rates.py"));
    assert!(scheduler.submit_watch_event_for_tests(Ok(event)));
    assert_eq!(warned(), (true, true), "a change during the import");
    drop(release);
    import.await.unwrap().unwrap();
    runtime.settled_for_tests(None).await.unwrap();
    assert!(!warned().0, "compared after the import");
}
