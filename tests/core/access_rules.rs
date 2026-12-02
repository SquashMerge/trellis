//! #1266: access rules through a published index, as `trellis rules check` and
//! `trellis_rules_explain` answer them.
#![cfg(feature = "test-support")]
use serde_json::{Value, json};
use std::{
    fs,
    sync::{Arc, atomic::AtomicBool},
};
use trellis::{
    indexer::{IndexOptions, index_workspace_bundle},
    model::{CancelFlag, IndexPin},
    store::Store,
};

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

/// The `rule` instances of `data`, as (source path, destination path or package, status).
fn instances(data: &Value, rule: &str) -> Vec<(String, String, String)> {
    let mut rows: Vec<_> = data["instances"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["rule"] == rule)
        .map(|row| {
            let destination = &row["destination"];
            (
                row["target"]["path"].as_str().unwrap().to_owned(),
                destination["path"]
                    .as_str()
                    .or(destination["package"].as_str())
                    .unwrap()
                    .to_owned(),
                row["status"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    rows.sort();
    rows
}

fn owned(rows: &[(&str, &str, &str)]) -> Vec<(String, String, String)> {
    rows.iter()
        .map(|(a, b, c)| ((*a).to_owned(), (*b).to_owned(), (*c).to_owned()))
        .collect()
}

/// Explain of the one `rule` instance from `source`, with its destination.
fn explain(store: &Store, pin: IndexPin, check: &Value, rule: &str, source: &str) -> Value {
    let row = check["instances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["rule"] == rule && row["target"]["path"] == source)
        .unwrap();
    read(
        store,
        "explain",
        json!({"expectedBasis":pin,"rule":rule,"target":row["target"],
            "destination":row["destination"]}),
    )
}

#[test]
fn a_scoped_npm_package_may_be_used_only_from_its_layer() {
    // Acceptance 1 and 6.
    let import =
        "import { invoke } from '@tauri-apps/api/core';\nexport function go() { invoke('x'); }\n";
    let (_state, _root, store, pin) = fixture(&[
        (
            "package.json",
            r#"{"name":"web","dependencies":{"@tauri-apps/api":"^2.0.0"}}"#,
        ),
        ("app/web/src/main.ts", import),
        ("app/web/src/ipc/client.ts", import),
        (
            ".trellis/rules.toml",
            r#"version = 1
[layers.ipc]
order = 2
paths = ["app/web/src/ipc/**"]
[layers.ui]
order = 1
paths = ["app/web/src/*.ts"]
[[access_rules]]
id = "tauri-only-in-ipc"
select = [
  { language = "typescript", npm_scope = "@tauri-apps", stdlib = false },
  { language = "javascript", npm_scope = "@tauri-apps", stdlib = false },
]
allow_only_from = ["ipc"]
"#,
        ),
    ]);
    let check = read(&store, "check", json!({"expectedBasis":pin}));
    assert_eq!(
        instances(&check, "tauri-only-in-ipc"),
        owned(&[
            ("app/web/src/ipc/client.ts", "@tauri-apps/api", "conforms"),
            ("app/web/src/main.ts", "@tauri-apps/api", "deviates"),
        ]),
        "{check}"
    );
    let explained = explain(
        &store,
        pin,
        &check,
        "tauri-only-in-ipc",
        "app/web/src/main.ts",
    );
    let rows = explained["instances"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["destination"]["package"], "@tauri-apps/api");
    assert_eq!(rows[0]["status"], "deviates");
    // The package's descriptor closes over the explained instance.
    assert!(
        explained["externalPackages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|package| package["identity"] == rows[0]["destination"])
    );
}

#[test]
fn a_crate_may_be_used_only_from_its_adapter_and_its_files_may_not_call_each_other() {
    // Acceptance 2, and `within` through a revision's core.
    let (_state, _root, store, pin) = fixture(&[
        (
            "Cargo.toml",
            "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\nrquickjs = \"0.6\"\n",
        ),
        (
            "src/lib.rs",
            "pub mod loader;\npub mod engine_user;\npub fn start() { engine_user::run(); }\n",
        ),
        (
            "src/loader.rs",
            "use rquickjs::Runtime;\npub fn load() -> Option<Runtime> { None }\n",
        ),
        (
            "src/engine_user.rs",
            "use rquickjs::Runtime;\npub fn run() -> Option<Runtime> { None }\n",
        ),
        (
            ".trellis/rules.toml",
            r#"version = 1
[layers.loader]
order = 2
paths = ["src/loader.rs"]
[layers.app]
order = 1
paths = ["src/lib.rs", "src/engine_user.rs"]
[[access_rules]]
id = "engine-only-in-loader"
select = [{ language = "rust", package = "rquickjs", stdlib = false }]
allow_only_from = ["loader"]
[[access_rules]]
id = "app-files-do-not-call-each-other"
select = [{ layer = "app" }]
within = "forbid_calls"
"#,
        ),
    ]);
    let check = read(&store, "check", json!({"expectedBasis":pin}));
    assert_eq!(
        instances(&check, "engine-only-in-loader"),
        owned(&[
            ("src/engine_user.rs", "rquickjs", "deviates"),
            ("src/loader.rs", "rquickjs", "conforms"),
        ]),
        "{check}"
    );
    assert_eq!(
        instances(&check, "app-files-do-not-call-each-other"),
        owned(&[("src/lib.rs", "src/engine_user.rs", "deviates")])
    );
    let explained = explain(
        &store,
        pin,
        &check,
        "app-files-do-not-call-each-other",
        "src/lib.rs",
    );
    let row = &explained["instances"][0];
    assert_eq!(row["referenceCount"], 1);
    assert_eq!(row["evidence"][0]["relationKind"], "call");
    assert!(check["limitations"].as_array().unwrap().iter().any(|line| {
        line.as_str()
            .unwrap()
            .starts_with("Access rules: 0 unresolved references and 0 calls")
    }));
}
