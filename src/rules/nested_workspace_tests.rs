//! #1569, slice 1: what a proved nested Cargo workspace root changes for the rules, and
//! what a refused one leaves alone. The two rule kinds that read the whole checkout can
//! change a row whose source is outside the nested root: `[[centralize]]` (#1273) and
//! `declare_only_in` (#1269).
//!
//! The fixtures were added with the results the base commit gives, before the change; each
//! expectation it changed is marked "Expected change".
//!
//! Since slice 3 a proved nested workspace the root file does not absorb is its own app and
//! scope, so these rules files author an app at `.`, which absorbs every nested workspace
//! and keeps them in the root scope, where these results hold for good
//! (`nested_app_tests.rs` has the nested-app counterparts).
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

#[test]
fn declared_dependency_adds_an_outside_call_to_rule_evidence() {
    // Slice 2 adds the call beside the retained declaration import.
    let binds = true;
    let outer = package("outer", "[dependencies]\nservice = { path = \"inner\" }\n");
    let service = package("service", PROVED);
    let shot = snapshot(&[
        ("Cargo.toml", &outer),
        ("src/main.rs", "fn main() { service::work(); }\n"),
        ("inner/Cargo.toml", &service),
        ("inner/src/lib.rs", "pub fn work() {}\n"),
    ]);
    // An app authored at `.` absorbs the nested workspace (#1569, slice 3), so these are
    // root-scope pairs, as slice 2 left them.
    let layers = "version=1\n[layers.outer]\norder=1\npaths=['src/**']\n[layers.inner]\norder=2\npaths=['inner/**']\nproduction=false\n[apps.whole]\nroots=['.']\n";
    let access =
        "[[access_rules]]\nid='protect'\nselect=[{layer='inner'}]\nforbid_from=['src/**']\n";
    let data = check(&format!("{layers}{access}"), &shot);
    for rule in ["$layers", "$non_production", "protect"] {
        let row = super::access_tests::row(&data, rule, "src/main.rs", "inner/src/lib.rs");
        assert_eq!(row["referenceCount"], if binds { 2 } else { 1 }, "{row}");
        assert_eq!(row["kindCounts"]["import"], 1);
        if binds {
            assert_eq!(row["kindCounts"]["call"], 1);
        }
        if rule != "$layers" {
            assert_eq!(row["status"], "deviates");
        }
        let exception = format!(
            "[[exceptions]]\nrule='{rule}'\ntarget={{language='rust',path='src/main.rs'}}\ndestination={{language='rust',path='inner/src/lib.rs'}}\nreason='Reviewed pair'\n"
        );
        let excepted = check(&format!("{layers}{access}{exception}"), &shot);
        let row = super::access_tests::row(&excepted, rule, "src/main.rs", "inner/src/lib.rs");
        assert_eq!(row["exceptionReason"], "Reviewed pair", "{row}");
    }
    let within = "version=1\n[apps.whole]\nroots=['.']\n[layers.all]\norder=1\npaths=['**']\n[[access_rules]]\nid='quiet'\nselect=[{layer='all'}]\nwithin='forbid_calls'\n";
    let data = check(within, &shot);
    assert_eq!(rows(&data, "instances", "quiet").len(), usize::from(binds));
    if binds {
        let row = super::access_tests::row(&data, "quiet", "src/main.rs", "inner/src/lib.rs");
        assert_eq!(row["referenceCount"], 1);
        assert_eq!(row["status"], "deviates");
        let exception = "[[exceptions]]\nrule='quiet'\ntarget={language='rust',path='src/main.rs'}\ndestination={language='rust',path='inner/src/lib.rs'}\nreason='Reviewed pair'\n";
        let data = check(&format!("{within}{exception}"), &shot);
        let row = super::access_tests::row(&data, "quiet", "src/main.rs", "inner/src/lib.rs");
        assert_eq!(row["exceptionReason"], "Reviewed pair");
    }
    // Not absorbed, the nested workspace is its own app (#1569, slice 3): the bound call and
    // the declaration import are one pair between two apps, `cross_app` under `$layers`.
    let data = check(
        "version=1\n[layers.outer]\norder=1\npaths=['src/**']\n",
        &shot,
    );
    let row = super::access_tests::row(&data, "$layers", "src/main.rs", "inner/src/lib.rs");
    assert_eq!(
        (&row["status"], &row["unresolved"], &row["destinationLayer"]),
        (&json!("unknown"), &json!(["cross_app"]), &json!("inner"))
    );
    assert_eq!(row["referenceCount"], 2, "{row}");
}

const SERVER: &str = r#"
const express = require("express");
const app = express();
app.get("/api/items/:id", h);
function h() {}
"#;
const ITEM: &str = "GET /api/items/{id}";
const CENTRALIZE: &str = "version = 1\n[layers.all]\norder = 1\npaths = [\"**\"]\n[[centralize]]\nid = \"one-owner\"\nresources = [\"endpoint\"]\nowner = \"file\"\naccess = \"any\"\n[apps.whole]\nroots = [\".\"]\n";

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
[apps.whole]
roots = ["."]
"#;
const DENY: &str = r#"version = 1
[external_policy]
deny = [{ language = "rust", package = "axum", stdlib = false, declarations = true }]
[apps.whole]
roots = ["."]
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

// ---------------------------------------------------------------------------------------
// #1269 comparisons: a declaration needs its own workspace root. Added with the results
// the first implementation gave; "Expected change" marks what the fix changed.
// ---------------------------------------------------------------------------------------

const TOOLS: &str = "[workspace]\nmembers = [\"gen\"]\n[workspace.dependencies]\naxum = \"0.7\"\n";
const GEN: &str = "tools/gen/src/lib.rs";
const DIRECT: &str = "[dependencies]\naxum = \"0.7\"\n";
const INHERITED: &str = "[dependencies]\naxum = { workspace = true }\n";

/// A virtual nested workspace `tools` with the manifest `root`, when it is retained, whose
/// member `gen` has `tables`; and a second nested workspace `other`, with the manifest
/// `other`, whose member declares nothing.
fn nested_declarer(root: Option<&str>, tables: &str, other: &str) -> Snapshot {
    let generator = package("gen", tables);
    let quiet = package("quiet", "");
    let mut files = vec![
        ("src/lib.rs", "pub fn top() {}\n"),
        ("tools/gen/Cargo.toml", generator.as_str()),
        (GEN, "pub fn run() {}\n"),
        ("other/Cargo.toml", other),
        ("other/quiet/Cargo.toml", quiet.as_str()),
        ("other/quiet/src/lib.rs", "pub fn run() {}\n"),
    ];
    if let Some(root) = root {
        files.push(("tools/Cargo.toml", root));
    }
    snapshot(&files)
}

const OTHER: &str = "[workspace]\nmembers = [\"quiet\"]\n";

/// The rules diff of the checks of two snapshots under `DENY`.
fn diff_of(base: &Snapshot, head: &Snapshot) -> Value {
    let (base, head) = (check(DENY, base), check(DENY, head));
    let standing = BTreeMap::new();
    let side = |check| DiffSide {
        check,
        standing: &standing,
        workspace: None,
        guards: None,
        explain: true,
    };
    diff(side(&base), side(&head), &mut || Ok(())).unwrap()
}

/// The diff's (new, fixed, unconfirmed) counts.
fn changes(answer: &Value) -> (u64, u64, u64) {
    let count = |key: &str| answer["counts"][key].as_u64().unwrap();
    (count("new"), count("fixed"), count("unconfirmed"))
}

/// The one unconfirmed change's direction and reasons.
fn unconfirmed(answer: &Value) -> (&Value, &Value) {
    let change = &answer["unconfirmed"][0];
    (&change["direction"], &change["reasons"])
}

/// A nested member's declaration that disappears because its own workspace root stopped
/// being a proved root, with the member's manifest, source and declaration untouched, was
/// not judged on that side. A standalone check reports nothing for the root.
#[test]
fn a_declaration_lost_with_its_nested_root_proof() {
    for tables in [DIRECT, INHERITED] {
        let proved = nested_declarer(Some(TOOLS), tables, OTHER);
        assert_eq!(
            outcome(DENY, &proved, DECLARATIONS),
            Ok(pairs(&[(GEN, "deviates")]))
        );
        for broken in [
            // The root's TOML is corrupt.
            "[workspace\n".to_owned(),
            // Its `[workspace]` cannot be read.
            "[workspace]\nmembers = 1\n".to_owned(),
            // It is refused: a `members` entry leaves its directory.
            TOOLS.replace("[\"gen\"]", "[\"gen\", \"../src\"]"),
            // It gained `package.workspace`, so it is no root.
            format!(
                "{TOOLS}[package]\nname = \"tools\"\nversion = \"0.1.0\"\nworkspace = \"..\"\n"
            ),
        ] {
            let lost = nested_declarer(Some(&broken), tables, OTHER);
            let data = check(DENY, &lost);
            assert_eq!(rows(&data, "instances", DECLARATIONS), vec![], "{broken}");
            // Standalone: no entry for a nested root that is not proved.
            assert_eq!(data[UNPROVED_MANIFESTS], json!([]), "{broken}");
            // Expected change: the CLI-only comparison field names the root as a nested
            // manifest that is no proved root, and `other` as a proved one.
            let set = &lost.documents[0].key.source_set_id;
            assert_eq!(
                data[NESTED_WORKSPACE_ROOTS],
                json!({"proved":[{"sourceSetId":set,"path":"other/Cargo.toml",
                    "members":["other/quiet/Cargo.toml"]}],
                    "unproved":[{"sourceSetId":set,"path":"tools/Cargo.toml"}]}),
                "{broken}"
            );
            // The root broke. Expected change: unconfirmed, not fixed.
            let answer = diff_of(&proved, &lost);
            assert_eq!(changes(&answer), (0, 0, 1), "{broken}: {answer}");
            assert_eq!(
                unconfirmed(&answer),
                (&json!("disappeared"), &json!(["unknown"])),
                "{broken}"
            );
            // The root was repaired. Expected change: unconfirmed, not new.
            let answer = diff_of(&lost, &proved);
            assert_eq!(changes(&answer), (0, 0, 1), "{broken}: {answer}");
            assert_eq!(
                unconfirmed(&answer),
                (&json!("appeared"), &json!(["unknown"])),
                "{broken}"
            );
        }
    }
}

/// The controls: a declaration that goes while its member and its root are still proved is
/// fixed, whatever another workspace's root does; so is one whose root is no longer
/// retained, or no longer has a `workspace` key, as its members are no longer members.
#[test]
fn a_declaration_removed_with_healthy_prerequisites_is_fixed() {
    for tables in [DIRECT, INHERITED] {
        let proved = nested_declarer(Some(TOOLS), tables, OTHER);
        for head in [
            nested_declarer(Some(TOOLS), "", OTHER),
            // Another workspace's root broke in the same change.
            nested_declarer(Some(TOOLS), "", "[workspace\n"),
            nested_declarer(None, tables, OTHER),
            nested_declarer(Some(""), tables, OTHER),
        ] {
            let answer = diff_of(&proved, &head);
            assert_eq!(changes(&answer), (0, 1, 0), "{answer}");
            let answer = diff_of(&head, &proved);
            assert_eq!(changes(&answer), (1, 0, 0), "{answer}");
        }
    }
}

/// A disjoint workspace `tools/service` under the directory of another nested root,
/// `tools`. Its member `app` declares `axum` with `tables`.
fn under_another_root(tools: &str, service: &str, tables: &str) -> Snapshot {
    let app = package("app", tables);
    let peer = package("peer", "");
    snapshot(&[
        ("src/lib.rs", "pub fn top() {}\n"),
        ("tools/Cargo.toml", tools),
        ("tools/peer/Cargo.toml", &peer),
        ("tools/peer/src/lib.rs", "pub fn run() {}\n"),
        ("tools/service/Cargo.toml", service),
        ("tools/service/app/Cargo.toml", &app),
        ("tools/service/app/src/lib.rs", "pub fn run() {}\n"),
    ])
}

/// A declaration's root is the one its member belongs to, never a root that is only above
/// it in the tree: `tools/Cargo.toml` is corrupted in the change that removes the
/// dependency, and `tools/service` and `app` stay proved, so the removal is a fix. The
/// member's own root breaking is the other case.
#[test]
fn a_root_above_a_declarations_own_root_is_no_prerequisite() {
    let above = "[workspace]\nmembers = [\"peer\"]\n";
    let own = "[workspace]\nmembers = [\"app\"]\n[workspace.dependencies]\naxum = \"0.7\"\n";
    for tables in [DIRECT, INHERITED] {
        let proved = under_another_root(above, own, tables);
        assert_eq!(
            outcome(DENY, &proved, DECLARATIONS),
            Ok(pairs(&[("tools/service/app/src/lib.rs", "deviates")]))
        );
        let removed = under_another_root("[workspace\n", own, "");
        assert_eq!(changes(&diff_of(&proved, &removed)), (0, 1, 0));
        assert_eq!(changes(&diff_of(&removed, &proved)), (1, 0, 0));
        // Its own root breaks, with the root above it still proved. Expected change:
        // unconfirmed both ways.
        let lost = under_another_root(above, "[workspace\n", tables);
        assert_eq!(changes(&diff_of(&proved, &lost)), (0, 0, 1));
        assert_eq!(changes(&diff_of(&lost, &proved)), (0, 0, 1));
    }
}
