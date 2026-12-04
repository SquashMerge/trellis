//! Delta batches end to end (#1416): the test stand-in runs a full emission, then, after an
//! edit, re-emits only the edited document and asks for a delta. The run forms the delta on
//! its selected base, the import worker admits it, and the selection names both batches.
#![cfg(feature = "test-support")]
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::fs;

use crate::producer_run::{STUB, World, reply, stderr};
use crate::semantic_batch_support::{DocSpec, edit_scip};

/// The selection of the stub at the head: `(batch_id, base_batch_id, deltas_on_base)`.
fn head_selection(world: &World) -> (i64, Option<i64>, i64) {
    let db =
        Connection::open_with_flags(world.index_db(), OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    db.query_row(
        "SELECT s.batch_id,s.base_batch_id,s.deltas_on_base FROM semantic_revision_raw_selections s \
         JOIN index_metadata m ON m.singleton=1 \
         WHERE s.revision_id='pin:v1:'||m.index_generation||':'||m.index_revision AND s.producer_id=?1",
        [STUB],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )
    .unwrap()
}

fn imported(world: &World) -> Value {
    let output = world.run(&[]);
    let reply = reply(&output);
    assert!(output.status.success(), "{reply} {}", stderr(&output));
    assert_eq!(reply["outcome"], "imported", "{reply}");
    reply
}

#[test]
fn a_stub_run_submits_a_full_batch_then_a_delta() {
    let world = World::new();
    world.emitting();
    let first = imported(&world);
    let (base, none, zero) = head_selection(&world);
    assert_eq!((none, zero), (None, 0));
    // Each run records its effective settings, which a delta must share with its base.
    let record = world.record(first["runId"].as_str().unwrap());
    assert_eq!(record["settingsSha256"].as_str().unwrap().len(), 64);

    // Edit one document and publish N.
    let path = "javascript/u00001.js";
    fs::write(
        world.checkout.root.join(path),
        "function edited() { g(); }\n",
    )
    .unwrap();
    let output = world
        .checkout
        .cli()
        .args(["index", "--workspace"])
        .arg(&world.checkout.root)
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", stderr(&output));

    // The stub re-emits only the edited document and asks for a delta.
    let fixture = crate::semantic_batch_support::BatchFixture::from_published(
        &world.index_db(),
        &world.checkout.root,
    )
    .synthetic();
    let doc = DocSpec::new(path)
        .occurrence(&[0, 9, 15], &[], "pkg edited.", 1)
        .symbol("pkg edited.", 17, &[]);
    let artifact = edit_scip(&fixture.scip_bytes("javascript", &[doc]), |index| {
        index.metadata.as_mut().unwrap().project_root = String::new();
    });
    let artifact_path = world.stub_dir.path().join("delta.scip");
    fs::write(&artifact_path, artifact).unwrap();
    world.mode(json!({"emit": artifact_path, "delta": {"reemitted": [path]}}));
    let second = imported(&world);
    let (delta, delta_base, deltas) = head_selection(&world);
    assert_ne!(delta, base);
    assert_eq!(delta_base, Some(base));
    assert_eq!(deltas, 1);
    let report = &second["import"]["report"];
    assert!(report.is_object(), "{second}");
}

/// #1511: a delta's coverage counts its inherited documents as the base left them. A base
/// that covers one document of many warns; a delta that re-emits that one document inherits
/// every other document's exclusion, so it covers as little and still warns.
#[test]
fn a_delta_on_a_low_coverage_base_still_warns() {
    let world = World::new();
    let path = "javascript/u00001.js";
    // Enough sources that one is under a quarter of them.
    for n in 0..7 {
        fs::write(
            world.checkout.root.join(format!("javascript/extra{n}.js")),
            format!("function extra{n}() {{}}\n"),
        )
        .unwrap();
    }
    let output = world
        .checkout
        .cli()
        .args(["index", "--workspace"])
        .arg(&world.checkout.root)
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", stderr(&output));
    let fixture = crate::semantic_batch_support::BatchFixture::from_published(
        &world.index_db(),
        &world.checkout.root,
    )
    .synthetic();
    let sources = fixture.paths("javascript").len() as u64;
    assert!(sources >= 8, "{sources}");
    let base = edit_scip(
        &fixture.scip_bytes("javascript", &[DocSpec::new(path)]),
        |index| {
            index.metadata.as_mut().unwrap().project_root = String::new();
        },
    );
    let base_path = world.stub_dir.path().join("base.scip");
    fs::write(&base_path, base).unwrap();
    world.mode(json!({"emit": base_path}));
    let first = imported(&world);
    assert_eq!(first["coverage"]["documents"], 1, "{first}");
    assert_eq!(first["coverage"]["sources"], sources, "{first}");
    assert!(first["coverage"]["warning"].is_string(), "{first}");

    fs::write(
        world.checkout.root.join(path),
        "function edited() { g(); }\n",
    )
    .unwrap();
    let output = world
        .checkout
        .cli()
        .args(["index", "--workspace"])
        .arg(&world.checkout.root)
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", stderr(&output));
    let fixture = crate::semantic_batch_support::BatchFixture::from_published(
        &world.index_db(),
        &world.checkout.root,
    )
    .synthetic();
    let doc = DocSpec::new(path)
        .occurrence(&[0, 9, 15], &[], "pkg edited.", 1)
        .symbol("pkg edited.", 17, &[]);
    let artifact = edit_scip(&fixture.scip_bytes("javascript", &[doc]), |index| {
        index.metadata.as_mut().unwrap().project_root = String::new();
    });
    let artifact_path = world.stub_dir.path().join("delta.scip");
    fs::write(&artifact_path, artifact).unwrap();
    world.mode(json!({"emit": artifact_path, "delta": {"reemitted": [path]}}));
    let second = imported(&world);
    let (_, delta_base, _) = head_selection(&world);
    assert!(delta_base.is_some(), "the second run is a delta");
    assert_eq!(second["coverage"]["documents"], 1, "{second}");
    assert_eq!(second["coverage"]["sources"], sources, "{second}");
    assert!(second["coverage"]["warning"].is_string(), "{second}");
    // Status shows the newest imported run's coverage.
    let status = world.status();
    let entry = status["producers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["coverage"].is_object())
        .unwrap_or_else(|| panic!("{status}"));
    assert_eq!(entry["coverage"], second["coverage"]);
}
