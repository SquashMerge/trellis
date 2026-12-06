//! #1569, slice 1: what a proved nested Cargo workspace root changes for the rules, and
//! what a refused one leaves alone. The two rule kinds that read the whole checkout can
//! change a row whose source is outside the nested root: `[[centralize]]` (#1273) and
//! `declare_only_in` (#1269).
//!
//! The fixtures were added with the results the base commit gives, before the change; each
//! expectation it changed is marked "Expected change".
use super::access_tests::{check, check_paths, rows};
use super::*;
use crate::architecture_inputs::ManifestInput;
use crate::references::Snapshot;

/// The admitted snapshot of `files`, its `Cargo.toml` files captured as manifests.
fn snapshot(files: &[(&str, &str)]) -> Snapshot {
    let mut snapshot = super::access_tests::snapshot(files);
    let source_set = snapshot.documents[0].key.source_set_id.clone();
    snapshot.manifests = files
        .iter()
        .filter(|(path, _)| *path == "Cargo.toml" || path.ends_with("/Cargo.toml"))
        .map(|(path, text)| ManifestInput {
            source_set_id: source_set.clone(),
            native_revision_id: "native:test".into(),
            dependency_hash: "0".repeat(64),
            path: (*path).to_owned(),
            content_hash: Some(format!("{:064x}", text.len())),
            bytes: Some(text.as_bytes().to_vec()),
        })
        .collect();
    snapshot
}

/// A package manifest of `name` with `tables` after `[package]`.
fn package(name: &str, tables: &str) -> String {
    format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n{tables}")
}

/// A disjoint nested root, and the same manifest refused: a `members` entry leaves its
/// directory.
const PROVED: &str = "[workspace]\n";
const REFUSED: &str = "[workspace]\nmembers = [\"../srv\"]\n";

const SERVER: &str = r#"
const express = require("express");
const app = express();
app.get("/api/items/:id", h);
function h() {}
"#;
const ITEM: &str = "GET /api/items/{id}";
const CENTRALIZE: &str = "version = 1\n[layers.all]\norder = 1\npaths = [\"**\"]\n[[centralize]]\nid = \"one-owner\"\nresources = [\"endpoint\"]\nowner = \"file\"\naccess = \"any\"\n";

fn client(name: &str) -> String {
    format!(
        "use reqwest::Client;\npub async fn {name}(client: &Client, id: u32) {{ client.get(format!(\"/api/items/{{}}\", id)).send().await; }}\n"
    )
}

/// An outer `src/client.rs` and a nested `inner/src/lib.rs` that each call one endpoint
/// through `reqwest`, the nested manifest with `workspace` as its `[workspace]` table.
fn two_callers(workspace: &str) -> Snapshot {
    let outer = package("outer", "[dependencies]\nreqwest = \"0.12\"\n");
    let inner = package(
        "inner",
        &format!("{workspace}[dependencies]\nreqwest = \"0.12\"\n"),
    );
    snapshot(&[
        ("srv/app.js", SERVER),
        ("Cargo.toml", &outer),
        ("src/lib.rs", "mod client;\n"),
        ("src/client.rs", &client("outer")),
        ("inner/Cargo.toml", &inner),
        ("inner/src/lib.rs", &client("inner")),
    ])
}

/// The `one-owner` rows as (source path, endpoint, status, owners).
fn owners(data: &Value) -> Vec<(String, String, String, Value)> {
    let mut rows: Vec<_> = data["instances"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["rule"] == "one-owner")
        .map(|row| {
            let destination = &row["destination"];
            (
                row["target"]["path"].as_str().unwrap().to_owned(),
                format!(
                    "{} {}",
                    destination["method"].as_str().unwrap(),
                    destination["pathTemplate"].as_str().unwrap()
                ),
                row["status"].as_str().unwrap().to_owned(),
                row["owners"].clone(),
            )
        })
        .collect();
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    rows
}

fn owner(source: &str, status: &str, count: u64) -> (String, String, String, Value) {
    (
        source.to_owned(),
        ITEM.to_owned(),
        status.to_owned(),
        json!(count),
    )
}

/// `[[centralize]]` counts the owners of an endpoint over the whole checkout. A Rust client
/// call is a rule site only when its crate is proved (#1274), so a call in a proved nested
/// workspace is a second owner of the outer caller's endpoint.
#[test]
fn a_nested_client_call_and_the_outer_owner_of_its_endpoint() {
    let filter = ["src/client.rs".to_owned()];
    // Expected change (#1569): with the nested root proved, its call is a second owner.
    // The outer row deviates, also in a check filtered to the outer file.
    let shot = two_callers(PROVED);
    assert_eq!(
        owners(&check(CENTRALIZE, &shot)),
        [
            owner("inner/src/lib.rs", "deviates", 2),
            owner("src/client.rs", "deviates", 2)
        ]
    );
    assert_eq!(
        owners(&check_paths(CENTRALIZE, &shot, &filter)),
        [owner("src/client.rs", "deviates", 2)]
    );
    // A refused nested root: as on the base commit.
    let shot = two_callers(REFUSED);
    assert_eq!(
        owners(&check(CENTRALIZE, &shot)),
        [owner("src/client.rs", "conforms", 1)]
    );
    assert_eq!(
        owners(&check_paths(CENTRALIZE, &shot, &filter)),
        [owner("src/client.rs", "conforms", 1)]
    );
}

const ONLY_IN: &str = r#"version = 1
[[access_rules]]
id = "axum-only-in-gen"
select = [{ language = "rust", package = "axum", stdlib = false }]
declare_only_in = ["gen"]
"#;
const DENY: &str = r#"version = 1
[external_policy]
deny = [{ language = "rust", package = "axum", stdlib = false, declarations = true }]
"#;

/// A member `app` of the checkout's root and a nested workspace package `gen`, each
/// declaring `axum`; the nested manifest has `workspace` as its `[workspace]` table.
fn two_declarers(workspace: &str) -> Snapshot {
    let app = package("app", "[dependencies]\naxum = \"0.7\"\n");
    let generator = package(
        "gen",
        &format!("{workspace}[dependencies]\naxum = \"0.7\"\n"),
    );
    snapshot(&[
        ("Cargo.toml", "[workspace]\nmembers = [\"crates/app\"]\n"),
        ("crates/app/Cargo.toml", &app),
        ("crates/app/src/lib.rs", "pub fn run() {}\n"),
        ("tools/gen/Cargo.toml", &generator),
        ("tools/gen/src/lib.rs", "pub fn run() {}\n"),
        ("srv/keep.rs", "pub fn keep() {}\n"),
    ])
}

/// The outcome of the check: its rows of `rule`, or the kind of its located error.
fn outcome(text: &str, snapshot: &Snapshot, rule: &str) -> Result<Vec<(String, String)>, String> {
    let config = parse(text).unwrap();
    let refs = project_for_rules(
        &[&config],
        snapshot,
        &[],
        None,
        None,
        &[],
        5,
        &mut || Ok(()),
    )
    .unwrap();
    match evaluate(&config, snapshot, &refs, &[], &mut || Ok(())) {
        Ok(data) => Ok(rows(&data, "instances", rule)
            .into_iter()
            .map(|(source, _, status)| (source, status))
            .collect()),
        Err(error) => {
            let d = diagnostic(&error).unwrap_or_else(|| panic!("{error}"));
            Err(d["kind"].as_str().unwrap().to_owned())
        }
    }
}

fn pairs(rows: &[(&str, &str)]) -> Vec<(String, String)> {
    rows.iter()
        .map(|(source, status)| ((*source).to_owned(), (*status).to_owned()))
        .collect()
}

/// A `declare_only_in` name is checked against the proved members of every workspace. A name
/// that names only a nested workspace's package is a `reference` error only while that
/// workspace is not proved.
#[test]
fn declare_only_in_naming_only_a_nested_member() {
    // Expected change (#1569): with the nested root proved, the name is valid, the nested
    // member's declaration conforms and the outer member's deviates.
    assert_eq!(
        outcome(ONLY_IN, &two_declarers(PROVED), "axum-only-in-gen"),
        Ok(pairs(&[
            ("crates/app/src/lib.rs", "deviates"),
            ("tools/gen/src/lib.rs", "conforms"),
        ]))
    );
    // A refused nested root: as on the base commit.
    assert_eq!(
        outcome(ONLY_IN, &two_declarers(REFUSED), "axum-only-in-gen"),
        Err("reference".to_owned())
    );
}

/// The declaration policy judges the members of every proved workspace: under a root `deny`
/// entry with `declarations = true`, a proved nested member's declaration is an instance
/// too.
#[test]
fn the_declaration_policy_and_a_nested_member() {
    // Expected change (#1569): with the nested root proved, its declaration deviates too.
    assert_eq!(
        outcome(DENY, &two_declarers(PROVED), DECLARATIONS),
        Ok(pairs(&[
            ("crates/app/src/lib.rs", "deviates"),
            ("tools/gen/src/lib.rs", "deviates"),
        ]))
    );
    // A refused nested root: as on the base commit.
    assert_eq!(
        outcome(DENY, &two_declarers(REFUSED), DECLARATIONS),
        Ok(pairs(&[("crates/app/src/lib.rs", "deviates")]))
    );
}

/// Two workspaces may each have a package of one name, and a `declare_only_in` name means
/// every proved member of that name: both are allowed. A manifest a proved nested root
/// lists that does not parse is in `unprovedManifests`.
#[test]
fn one_package_name_in_two_workspaces_and_an_unproved_nested_member() {
    let app = package("app", "[dependencies]\naxum = \"0.7\"\n");
    let other = package("other", "[dependencies]\naxum = \"0.7\"\n");
    let snapshot = snapshot(&[
        ("Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n"),
        ("crates/app/Cargo.toml", &app),
        ("crates/app/src/lib.rs", "pub fn run() {}\n"),
        ("crates/other/Cargo.toml", &other),
        ("crates/other/src/lib.rs", "pub fn run() {}\n"),
        (
            "tools/Cargo.toml",
            "[workspace]\nmembers = [\"app\", \"broken\"]\n",
        ),
        ("tools/app/Cargo.toml", &app),
        ("tools/app/src/lib.rs", "pub fn run() {}\n"),
        ("tools/broken/Cargo.toml", "[package"),
    ]);
    let text = ONLY_IN.replace("\"gen\"", "\"app\"");
    // Expected change (#1569): the nested `app` is a member too and conforms, and
    // `tools/broken/Cargo.toml` is listed.
    assert_eq!(
        outcome(&text, &snapshot, "axum-only-in-gen"),
        Ok(pairs(&[
            ("crates/app/src/lib.rs", "conforms"),
            ("crates/other/src/lib.rs", "deviates"),
            ("tools/app/src/lib.rs", "conforms"),
        ]))
    );
    let data = check(&text, &snapshot);
    let unproved: Vec<_> = data[UNPROVED_MANIFESTS]
        .as_array()
        .unwrap()
        .iter()
        .map(|manifest| manifest["path"].as_str().unwrap())
        .collect();
    assert_eq!(unproved, ["tools/broken/Cargo.toml"]);
}
