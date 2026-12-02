//! #1267: `[layer_policy] unassigned = "forbid"` through a published index, as
//! `trellis rules check`, `trellis_rules_explain` and the browser's Architecture reads see it.
#![cfg(feature = "test-support")]
use serde_json::{Value, json};
use std::{
    fs,
    sync::{Arc, atomic::AtomicBool},
};
use trellis::{
    indexer::{IndexOptions, index_workspace_bundle},
    metrics_read::MetricsOptions,
    model::{CancelFlag, IndexPin},
    store::Store,
};

const RULES: &str = "version = 1\n[layer_policy]\nunassigned = \"forbid\"\n[layers.app]\norder = 1\npaths = [\"src/app/**\"]\n";

fn fixture(files: &[(&str, &str)]) -> (tempfile::TempDir, tempfile::TempDir, Store, IndexPin) {
    let state = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    for (path, text) in files {
        let path = root.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let store =
        trellis::testing::retry_admission(|| Store::open_for_tests(state.path(), root.path()));
    let cancel: CancelFlag = Arc::new(AtomicBool::new(false));
    let baseline = store.index_baseline().unwrap();
    let leader = store.publication_for_tests().unwrap();
    let (graph, native, capture) = index_workspace_bundle(
        &IndexOptions::new(root.path().into()),
        store.root_id(),
        &cancel,
        |_| {},
    )
    .unwrap();
    let pin = store
        .publish_native(&graph, &capture, &native, &leader, baseline, &cancel)
        .unwrap();
    drop(leader);
    (state, root, store, pin)
}

fn read(store: &Store, kind: &str, arguments: Value) -> Value {
    let response = store.evidence_response().unwrap();
    let value = response
        .architecture_response(kind, &arguments, &mut || Ok(()))
        .unwrap();
    response.finish(value).unwrap()
}

/// The browser's Architecture summary.
fn view(store: &Store, pin: IndexPin) -> Value {
    let response = store.evidence_response().unwrap();
    let options = MetricsOptions {
        pin: Some(pin),
        aggregate: "max".into(),
        ..Default::default()
    };
    let value = response
        .architecture_view(&options, &mut || Ok(()))
        .unwrap();
    response.finish(value).unwrap()
}

/// One page of the browser's instance details under `filters`.
fn details(store: &Store, data: &Value, filters: &[(&str, &str)]) -> Value {
    let mut fields: std::collections::BTreeMap<String, String> = [
        ("kind", "instances".to_owned()),
        (
            "indexGeneration",
            data["indexGeneration"].as_str().unwrap().to_owned(),
        ),
        ("indexRevision", data["indexRevision"].to_string()),
        (
            "rulesHash",
            data["rulesFile"]["contentHash"]
                .as_str()
                .unwrap()
                .to_owned(),
        ),
        ("offset", "0".to_owned()),
        ("limit", "50".to_owned()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v))
    .collect();
    fields.extend(
        filters
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned())),
    );
    let query = trellis::architecture_details::Query::from_fields(fields).unwrap();
    let response = store.evidence_response().unwrap();
    let page = response
        .architecture_details(&query, &mut || Ok(()))
        .unwrap();
    response.finish(page).unwrap()
}

/// A production file no layer assigns deviates through the published index: in check and its
/// counts, in explain by rule and target alone, and in the browser's summary and detail reads.
/// A test file in no layer does not.
#[test]
fn an_unassigned_production_file_is_a_deviation_everywhere_the_check_is_read() {
    let (_state, _root, store, pin) = fixture(&[
        ("src/app/main.py", "def main():\n    pass\n"),
        ("src/new.py", "def lonely():\n    pass\n"),
        ("tests/test_new.py", "def test_lonely():\n    pass\n"),
        (".trellis/rules.toml", RULES),
    ]);
    let check = read(&store, "check", json!({"expectedBasis":pin}));
    let rows: Vec<&Value> = check["instances"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["rule"] == "$unassigned")
        .collect();
    assert_eq!(rows.len(), 1, "{check}");
    let row = rows[0];
    assert_eq!(row["target"]["path"], "src/new.py");
    assert!(row["destination"].is_null());
    assert_eq!(row["status"], "deviates");
    assert_eq!(check["counts"]["deviates"], 1, "{check}");
    assert_eq!(check["unassignedFileCount"], 2, "{check}");
    let explained = read(
        &store,
        "explain",
        json!({"expectedBasis":pin,"rule":"$unassigned","target":row["target"]}),
    );
    assert_eq!(explained["instances"], json!([row]), "{explained}");
    assert_eq!(explained["counts"]["deviates"], 1);
    // The browser: the summary's deviation count, and the instance in its detail reads.
    let data = view(&store, pin);
    assert_eq!(
        data["rules"]["counts"], check["counts"],
        "{}",
        data["rules"]
    );
    let page = details(
        &store,
        &data,
        &[("status", "deviates"), ("role", "production")],
    );
    let items = page["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{page}");
    assert_eq!(items[0]["instance"]["rule"], "$unassigned", "{page}");
    assert_eq!(items[0]["instance"]["target"]["path"], "src/new.py");
    let page = details(
        &store,
        &data,
        &[("rule", "$unassigned"), ("status", "conforms")],
    );
    assert_eq!(page["items"], json!([]), "{page}");
}

/// Prime's #1488 review: a valid `forbid` file with no layers has real deviations, so the
/// browser evaluates it as `rules check` does instead of stopping at `no_layers`. Without
/// `forbid`, a file with no layers still stops there.
#[test]
fn the_browser_evaluates_a_forbid_file_with_no_layers() {
    let (_state, root, store, pin) = fixture(&[
        ("src/a.py", "def a():\n    pass\n"),
        ("src/b.py", "def b():\n    pass\n"),
        ("tests/test_a.py", "def test_a():\n    pass\n"),
        (
            ".trellis/rules.toml",
            "version = 1\n[layer_policy]\nunassigned = \"forbid\"\n",
        ),
    ]);
    let check = read(&store, "check", json!({"expectedBasis":pin}));
    assert_eq!(check["counts"]["deviates"], 2, "{check}");
    let data = view(&store, pin);
    assert_eq!(data["state"], "ready", "{data}");
    assert_eq!(data["layers"], json!([]));
    assert_eq!(
        data["rules"]["counts"], check["counts"],
        "{}",
        data["rules"]
    );
    let page = details(
        &store,
        &data,
        &[("rule", "$unassigned"), ("status", "deviates")],
    );
    let mut paths: Vec<&str> = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["instance"]["target"]["path"].as_str().unwrap())
        .collect();
    paths.sort();
    assert_eq!(paths, ["src/a.py", "src/b.py"], "{page}");
    fs::write(root.path().join(".trellis/rules.toml"), "version = 1\n").unwrap();
    let data = view(&store, pin);
    assert_eq!(data["state"], "no_layers", "{data}");
    assert!(data["rules"].is_null(), "{data}");
}
