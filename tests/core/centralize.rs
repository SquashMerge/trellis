//! #1273: `[[centralize]]` through a published index and its architecture core, as
//! `trellis rules check`, `trellis_rules_explain` and `trellis_endpoints` answer them.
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

const SERVER: &str = r#"
const express = require("express");
const app = express();
app.get("/api/items/:id", h);
function h() {}
"#;

const GET_ITEM: &str = "export function load(id) { return fetch(\"/api/items/\" + id); }\n";

fn rows(data: &Value, field: &str) -> Vec<(String, Value, String)> {
    let mut rows: Vec<_> = data[field]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["rule"] == "one-owner")
        .map(|row| {
            (
                row["target"]["path"].as_str().unwrap().to_owned(),
                row["destination"].clone(),
                row["status"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    rows
}

#[test]
fn one_app_with_a_resource_rule_judges_its_endpoint_callers_through_its_core() {
    // One manifest is one app: without the resource rule nothing would be extracted.
    let (_state, _root, store, pin) = fixture(&[
        (
            "package.json",
            r#"{"name":"web","dependencies":{"express":"^4.0.0"}}"#,
        ),
        ("srv/app.js", SERVER),
        ("web/a.js", GET_ITEM),
        ("web/b.js", GET_ITEM),
        ("web/a.test.js", GET_ITEM),
        (
            ".trellis/rules.toml",
            r#"version = 1
[layers.srv]
order = 1
paths = ["srv/**"]
[layers.web]
order = 2
paths = ["web/**"]
[[centralize]]
id = "one-owner"
resources = ["endpoint"]
owner = "file"
"#,
        ),
    ]);
    let check = read(&store, "check", json!({"expectedBasis":pin}));
    let endpoint = json!({"kind":"endpoint","method":"GET","pathTemplate":"/api/items/{id}"});
    assert_eq!(
        rows(&check, "instances"),
        vec![
            (
                "web/a.js".to_owned(),
                endpoint.clone(),
                "deviates".to_owned()
            ),
            (
                "web/b.js".to_owned(),
                endpoint.clone(),
                "deviates".to_owned()
            ),
        ],
        "{check}"
    );
    assert_eq!(
        rows(&check, "testOnly"),
        vec![(
            "web/a.test.js".to_owned(),
            endpoint.clone(),
            "deviates".to_owned()
        )],
        "{check}"
    );
    let row = check["instances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["rule"] == "one-owner" && row["target"]["path"] == "web/a.js")
        .unwrap();
    assert_eq!(row["owners"], 2);
    // A path filter narrows the rows, not the owners.
    let narrowed = read(
        &store,
        "check",
        json!({"expectedBasis":pin,"paths":["web/a.js"]}),
    );
    assert_eq!(
        rows(&narrowed, "instances"),
        vec![(
            "web/a.js".to_owned(),
            endpoint.clone(),
            "deviates".to_owned()
        )],
        "{narrowed}"
    );
    let explained = read(
        &store,
        "explain",
        json!({"expectedBasis":pin,"rule":"one-owner","target":row["target"],
            "destination":endpoint}),
    );
    let explained_rows = explained["instances"].as_array().unwrap();
    assert_eq!(explained_rows.len(), 1, "{explained}");
    assert_eq!(explained_rows[0]["evidence"][0]["request"]["method"], "GET");
    // `trellis_endpoints` reads the extraction the resource rule opened, without its test
    // calls (#788 outputs are unchanged by them).
    let endpoints = read(&store, "endpoints", json!({"expectedBasis":pin}));
    assert_eq!(endpoints["extracted"], true, "{endpoints}");
    let text = endpoints.to_string();
    assert!(
        text.contains("web/a.js") && text.contains("web/b.js"),
        "{endpoints}"
    );
    assert!(!text.contains("a.test.js"), "{endpoints}");
}

/// The published Rust fixture: a server route and two `cli` files calling it with `reqwest`,
/// under a `[[centralize]] owner = "file"` rule, with `cli_manifest` as the client's manifest.
fn rust_clients(cli_manifest: &str) -> (tempfile::TempDir, tempfile::TempDir, Store, IndexPin) {
    let call = |name: &str| {
        format!(
            "use reqwest::Client;\npub async fn {name}(client: &Client) {{ client.get(\"/api/items/42\").send().await; }}\n"
        )
    };
    let (a, b) = (call("a"), call("b"));
    fixture(&[
        (
            "Cargo.toml",
            "[workspace]\nmembers = [\"server\", \"cli\"]\n",
        ),
        (
            "server/Cargo.toml",
            "[package]\nname = \"api\"\nversion = \"0.1.0\"\n",
        ),
        (
            "server/src/main.rs",
            "async fn item() {}\nfn router() -> Router { Router::new().route(\"/api/items/{id}\", get(item)) }\nfn main() {}\n",
        ),
        ("cli/Cargo.toml", cli_manifest),
        ("cli/src/lib.rs", "mod a;\nmod b;\n"),
        ("cli/src/a.rs", &a),
        ("cli/src/b.rs", &b),
        (
            ".trellis/rules.toml",
            r#"version = 1
[layers.server]
order = 1
paths = ["server/**"]
[layers.cli]
order = 2
paths = ["cli/**"]
[[centralize]]
id = "one-owner"
resources = ["endpoint"]
owner = "file"
"#,
        ),
    ])
}

/// Whether `trellis_endpoints` lists both `cli` calls against the route.
fn lists_cli_calls(store: &Store, pin: IndexPin) {
    let endpoints = read(store, "endpoints", json!({"expectedBasis":pin}));
    assert_eq!(endpoints["extracted"], true, "{endpoints}");
    let text = endpoints.to_string();
    assert!(
        text.contains("/api/items/{id}")
            && text.contains("cli/src/a.rs")
            && text.contains("cli/src/b.rs"),
        "{endpoints}"
    );
}

/// #1274 acceptances 1 and 3 through a published index: Rust `reqwest` calls of a crate whose
/// own manifest binds `reqwest` are client sites. `trellis_endpoints` lists them against the
/// route, and two files calling it deviate under `owner = "file"`.
#[test]
fn rust_client_calls_are_endpoint_sites_through_the_core() {
    let (_state, _root, store, pin) = rust_clients(
        "[package]\nname = \"cli\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\nreqwest = \"0.12\"\n",
    );
    let check = read(&store, "check", json!({"expectedBasis":pin}));
    let endpoint = json!({"kind":"endpoint","method":"GET","pathTemplate":"/api/items/{id}"});
    assert_eq!(
        rows(&check, "instances"),
        vec![
            (
                "cli/src/a.rs".to_owned(),
                endpoint.clone(),
                "deviates".to_owned()
            ),
            (
                "cli/src/b.rs".to_owned(),
                endpoint.clone(),
                "deviates".to_owned()
            ),
        ],
        "{check}"
    );
    lists_cli_calls(&store, pin);
}

/// #1274 acceptance 4 (owner ruling 2026-12-03, rules only): a crate whose manifest doesn't
/// bind `reqwest` gives no rule site, not even an unknown row, and `trellis_endpoints` still
/// lists its calls.
#[test]
fn unproved_rust_client_calls_list_but_are_no_rule_sites() {
    let (_state, _root, store, pin) =
        rust_clients("[package]\nname = \"cli\"\nversion = \"0.1.0\"\n");
    let check = read(&store, "check", json!({"expectedBasis":pin}));
    assert_eq!(rows(&check, "instances"), vec![], "{check}");
    assert_eq!(rows(&check, "testOnly"), vec![], "{check}");
    lists_cli_calls(&store, pin);
}
