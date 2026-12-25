#![cfg(feature = "test-support")]
//! Explore's `metrics` aspect: its input rules, its cursors and the basis they are pinned to.
use crate::mcp_protocol::{architecture_built, published_inactive_checkout};
use serde_json::json;
use std::fs;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_metrics_1775_validation_and_cursors() {
    use crate::explore_catalog::{section, success};
    let checkout = crate::metrics_ranked_parity::explore_checkout().await;
    let mut session = checkout.session();
    let args = json!({"schemaVersion":1,"target":".","kind":"workspace","aspects":["metrics"],
        "metric":"parameters","limit":1});
    let first = session.explore(args.clone());
    success(&first);
    let total = section(&first, "metrics")["page"]["total"]
        .as_u64()
        .unwrap();
    assert!(total > 1);
    let mut next = args.clone();
    next["offset"] = json!(1);
    let unpinned = session.explore(next.clone());
    assert_eq!(unpinned["error"]["code"], "invalid_request");
    next["expectedBasis"] = first["basis"].clone();
    success(&session.explore(next.clone()));
    next["offset"] = json!(total);
    let last = session.explore(next.clone());
    success(&last);
    assert_eq!(section(&last, "metrics")["rows"], json!([]));
    assert_eq!(
        section(&last, "metrics")["page"],
        json!({"offset":total,"nextOffset":null,"total":total})
    );
    assert_eq!(last["partial"], true);
    next["offset"] = json!(total + 1);
    let past = session.explore(next);
    assert_eq!(past["error"]["code"], "range_too_large", "{past}");
    assert!(past.get("data").is_none());
    for (extra, code) in [
        (json!({"aspects":["declaration"]}), "invalid_request"),
        (json!({"metric":"sloc"}), "invalid_request"),
        (json!({"metric":null}), "invalid_request"),
        (json!({"limit":0}), "range_too_large"),
        (json!({"limit":51}), "range_too_large"),
        (json!({"offset":1.5}), "invalid_request"),
        (json!({"role":"production"}), "invalid_request"),
        (json!({"min":1}), "invalid_request"),
        (json!({"sourceSetId":"app"}), "invalid_request"),
    ] {
        let mut invalid = args.clone();
        invalid
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let failed = session.explore(invalid);
        assert_eq!(failed["error"]["code"], code, "{failed}");
        assert!(failed.get("data").is_none());
    }
    let mut implicit = args.clone();
    implicit.as_object_mut().unwrap().remove("aspects");
    assert_eq!(
        session.explore(implicit)["error"]["code"],
        "invalid_request"
    );
    let mut empty = args;
    empty["paths"] = json!(["not-indexed/**"]);
    let empty = session.explore(empty);
    success(&empty);
    assert_eq!(
        section(&empty, "metrics")["page"],
        json!({"offset":0,"nextOffset":null,"total":0})
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_metrics_1775_basis_and_rules_restart() {
    use crate::explore_catalog::{rows, section, success};
    let checkout = crate::metrics_ranked_parity::explore_checkout().await;
    let runtime = checkout
        .registry
        .lock()
        .await
        .runtime(&checkout.identity.root_key)
        .unwrap();
    let mut session = checkout.session();
    let args = json!({"schemaVersion":1,"target":"local","kind":"layer","aspects":["metrics"],
        "metric":"parameters","detail":"full","limit":1});
    let before = session.explore(args.clone());
    success(&before);
    let basis = before["basis"].clone();
    assert!(
        rows(section(&before, "metrics"), "metric")[0]["path"]
            .as_str()
            .unwrap()
            .starts_with("one/")
    );
    fs::write(
        checkout.identity.root.join(".trellis/rules.toml"),
        "version = 1\n[layers.local]\nshared = true\npaths = ['two/**']\n",
    )
    .unwrap();
    architecture_built(&checkout.registry, &checkout.identity).await;
    let mut restart = args.clone();
    restart["expectedBasis"] = basis.clone();
    let after = session.explore(restart.clone());
    success(&after);
    assert_eq!(after["basis"], basis, "rules are not code-basis inputs");
    assert!(
        rows(section(&after, "metrics"), "metric")[0]["path"]
            .as_str()
            .unwrap()
            .starts_with("two/")
    );
    // This intentionally succeeds at the changed membership: callers, not the server,
    // discard old pages and restart after rules edits.
    restart["offset"] = json!(1);
    let continued = session.explore(restart);
    success(&continued);
    assert!(
        rows(section(&continued, "metrics"), "metric")[0]["path"]
            .as_str()
            .unwrap()
            .starts_with("two/")
    );
    fs::write(
        checkout.identity.root.join(".trellis/rules.toml"),
        "version=[",
    )
    .unwrap();
    for (target, kind) in [("local", "layer"), ("one/package.json", "app")] {
        let failed = session.explore(json!({"schemaVersion":1,"target":target,"kind":kind,
            "aspects":["metrics"],"expectedBasis":basis}));
        assert_eq!(failed["error"]["code"], "invalid_rules", "{failed}");
        assert!(failed.get("data").is_none());
    }
    // Native metrics do not require valid rules.
    let native = session.explore(json!({"schemaVersion":1,"target":"one","kind":"directory",
        "aspects":["metrics"],"expectedBasis":basis}));
    success(&native);
    fs::remove_file(checkout.identity.root.join(".trellis/rules.toml")).unwrap();
    fs::write(
        checkout.identity.root.join("one/a.js"),
        "function edited() {}\n",
    )
    .unwrap();
    let indexed = runtime.clone();
    let root = checkout.identity.root.clone();
    tokio::task::spawn_blocking(move || {
        indexed.cli_index(&trellis::indexer::IndexOptions::new(root))
    })
    .await
    .unwrap()
    .unwrap();
    let conflict = session.explore(json!({"schemaVersion":1,"target":".","kind":"workspace",
        "aspects":["metrics"],"expectedBasis":basis}));
    assert_eq!(conflict["error"]["code"], "revision_conflict", "{conflict}");
    assert!(conflict.get("data").is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_metrics_1775_bounded_assignment_is_atomic() {
    use crate::explore_catalog::{Checkout, section, success};
    let temp = tempfile::tempdir().unwrap();
    let (identity, topology) =
        published_inactive_checkout(temp.path(), &crate::explore_catalog::files());
    let (checkout, _release) = Checkout::held(temp, identity, topology).await;
    let runtime = checkout
        .registry
        .lock()
        .await
        .runtime(&checkout.identity.root_key)
        .unwrap();
    let scheduler = runtime.browser_scheduler().unwrap();
    {
        let _bound = trellis::references::set_reference_work_limit_for_tests(0);
        scheduler.capture_architecture_work_limit_for_tests();
    }
    scheduler.architecture_hint();
    let idle = scheduler.clone();
    tokio::task::spawn_blocking(move || idle.await_architecture_idle_for_tests())
        .await
        .unwrap();
    let builds = scheduler.architecture_builds_for_tests();
    let mut session = checkout.session();
    for (target, kind) in [("srv", "app"), ("server", "layer")] {
        let failed = session.explore(json!({"schemaVersion":1,"target":target,"kind":kind,
            "aspects":["declaration","metrics"]}));
        assert_eq!(failed["error"]["code"], "bounded_work", "{failed}");
        assert!(failed.get("data").is_none());
    }
    let native = session.explore(json!({"schemaVersion":1,"target":".","kind":"workspace",
        "aspects":["metrics"]}));
    success(&native);
    assert!(
        section(&native, "metrics")["meta"]["metrics"]["eligibleCount"]
            .as_u64()
            .unwrap()
            > 0
    );
    assert_eq!(
        scheduler.architecture_builds_for_tests(),
        builds,
        "metrics must not submit replacement core work"
    );
}
