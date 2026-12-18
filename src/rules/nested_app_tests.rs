//! #1569, slice 3: a proved nested Cargo workspace is its own app. One test per decision of
//! the design note's slice 3: eligibility, one app per workspace, each absorption path,
//! scopes (a nested app inside another included), cross-app verdicts, and the root file's
//! checkout-wide rules stopping at a nested app's scope.
use super::access_tests::{check, rows};
use super::*;
use crate::architecture_inputs::ManifestInput;
use crate::references::Snapshot;

/// The admitted snapshot of `files`, its `Cargo.toml` and `package.json` files captured as
/// manifests.
pub(super) fn snapshot(files: &[(&str, &str)]) -> Snapshot {
    let mut snapshot = super::access_tests::snapshot(files);
    let source_set = snapshot.documents[0].key.source_set_id.clone();
    snapshot.manifests = manifests(&source_set, files);
    snapshot
}

/// The `Cargo.toml` and `package.json` files of `files`, as captured manifests.
pub(super) fn manifests(source_set: &str, files: &[(&str, &str)]) -> Vec<ManifestInput> {
    files
        .iter()
        .filter(|(path, _)| {
            let name = path.rsplit('/').next().unwrap();
            name == "Cargo.toml" || name == "package.json"
        })
        .map(|(path, text)| ManifestInput {
            source_set_id: source_set.to_owned(),
            native_revision_id: "native:test".into(),
            dependency_hash: "0".repeat(64),
            path: (*path).to_owned(),
            content_hash: Some(format!("{:064x}", text.len())),
            bytes: Some(text.as_bytes().to_vec()),
        })
        .collect()
}

pub(super) fn package(name: &str, tables: &str) -> String {
    format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n{tables}")
}

/// A disjoint nested root, and the same manifest refused: a `members` entry leaves its
/// directory.
const PROVED: &str = "[workspace]\nmembers = [\"tool\"]\n";
const REFUSED: &str = "[workspace]\nmembers = [\"tool\", \"../srv\"]\n";

/// One root layer over every path, with no `app` key.
const ALL: &str = "version = 1\n[layers.all]\norder = 1\npaths = [\"**\"]\n";

/// An outer binary package, and a nested workspace `inner` whose library has no binary, with
/// a member `tool` that has one and an npm package beside it. `outer_tables` and
/// `inner_tables` follow `[package]`; `workspace` is the nested `[workspace]` table.
fn checkout(workspace: &str, outer_tables: &str, inner_tables: &str) -> Snapshot {
    let outer = package("outer", outer_tables);
    let inner = package("inner", &format!("{workspace}{inner_tables}"));
    let tool = package("tool", "");
    snapshot(&[
        ("Cargo.toml", &outer),
        ("src/main.rs", "fn main() {}\n"),
        ("src/lib.rs", "pub fn shared() {}\n"),
        ("srv/keep.rs", "pub fn keep() {}\n"),
        ("inner/Cargo.toml", &inner),
        (
            "inner/src/lib.rs",
            "pub mod a;\npub fn run() {\n    a::go();\n}\n",
        ),
        ("inner/src/a.rs", "pub fn go() {}\n"),
        ("inner/tool/Cargo.toml", &tool),
        ("inner/tool/src/main.rs", "fn main() {}\n"),
        ("inner/web/package.json", "{\"name\":\"web\"}\n"),
        ("inner/web/app.js", "function app() {}\n"),
    ])
}

/// The check's evaluation of `text`: its payload and each file's layer.
fn evaluated(text: &str, snapshot: &Snapshot) -> (Value, BTreeMap<String, Option<String>>) {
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
    let evaluation = evaluate_with_layers(&config, snapshot, &refs, &[], &mut || Ok(())).unwrap();
    let layers = evaluation
        .layers
        .iter()
        .map(|(path, layer)| ((*path).to_owned(), layer.map(str::to_owned)))
        .collect();
    (evaluation.data, layers)
}

fn layer<'a>(layers: &'a BTreeMap<String, Option<String>>, path: &str) -> Option<&'a str> {
    layers
        .get(path)
        .unwrap_or_else(|| panic!("{path}: {layers:?}"))
        .as_deref()
}

/// The check's apps as (name, manifest).
fn apps(data: &Value) -> Vec<(String, Value)> {
    data["apps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|app| {
            (
                app["name"].as_str().unwrap().to_owned(),
                app["manifest"].clone(),
            )
        })
        .collect()
}

fn app(name: &str, manifest: &str) -> (String, Value) {
    (name.to_owned(), json!(manifest))
}

/// The prepared effective inventory of `text`.
fn inventory(text: &str, snapshot: &Snapshot) -> Vec<crate::apps::App> {
    prepare(&parse(text).unwrap(), snapshot, &mut || Ok(()))
        .unwrap()
        .apps()
        .to_vec()
}

/// Decisions 10 and 12: a proved nested workspace is one `cargo` app for its whole
/// workspace, with or without a binary of its own; no other manifest under its root detects
/// an app. Its files are in its implicit layer, named by its root, whatever the root file's
/// patterns match there, and count under it. A root file with one app of its own needs no
/// `app` key.
#[test]
fn a_nested_workspace_is_one_app_with_its_own_layer() {
    let shot = checkout(PROVED, "", "");
    let (data, layers) = evaluated(ALL, &shot);
    assert_eq!(
        apps(&data),
        [app("outer", "Cargo.toml"), app("inner", "inner/Cargo.toml")]
    );
    let nested = inventory(ALL, &shot)
        .into_iter()
        .find(|app| app.name == "inner")
        .unwrap();
    assert_eq!(
        (
            nested.kind,
            nested.roots.as_slice(),
            nested.entries.as_slice()
        ),
        (
            Some(crate::apps::AppKind::Cargo),
            &["inner".to_owned()][..],
            &["tool".to_owned()][..]
        )
    );
    for path in [
        "inner/src/lib.rs",
        "inner/src/a.rs",
        "inner/tool/src/main.rs",
        "inner/web/app.js",
    ] {
        assert_eq!(layer(&layers, path), Some("inner"), "{path}");
    }
    assert_eq!(layer(&layers, "src/main.rs"), Some("all"));
    assert_eq!(data["unassigned"], json!([]));
    // The nested module reference is a same-layer pair, counted under the nested app.
    assert_eq!(
        rows(&data, "instances", "$layers"),
        [(
            "inner/src/lib.rs".to_owned(),
            "inner/src/a.rs".to_owned(),
            "conforms".to_owned()
        )]
    );
    let row = &data["instances"][0];
    assert_eq!(
        (&row["sourceLayer"], &row["destinationLayer"]),
        (&json!("inner"), &json!("inner"))
    );
    assert_eq!(data["apps"][1]["counts"]["conforms"], 1, "{data}");
    assert_eq!(data["apps"][0]["counts"]["conforms"], 0, "{data}");
}

/// Decision 9: eligibility is the proof's. A nested root that is not disjoint is no app,
/// and its files stay files of the root file's layers.
#[test]
fn a_nested_root_that_is_not_proved_is_no_app() {
    let shot = checkout(REFUSED, "", "");
    // As on main, the npm package under it is an app of its own.
    let text = "version = 1\n[layers.all]\napp = \"outer\"\norder = 1\npaths = [\"**\"]\n";
    let (data, layers) = evaluated(text, &shot);
    assert_eq!(
        apps(&data),
        [
            app("outer", "Cargo.toml"),
            app("web", "inner/web/package.json")
        ]
    );
    assert_eq!(layer(&layers, "inner/src/lib.rs"), Some("all"));
    assert_eq!(layer(&layers, "inner/web/app.js"), Some("all"));
}

/// A nested `inner` workspace with a second workspace `inner/deep` inside it.
fn nested_in_nested() -> Snapshot {
    let outer = package("outer", "");
    let inner = package("inner", "[workspace]\n");
    let deep = package("deep", "[workspace]\n");
    snapshot(&[
        ("Cargo.toml", &outer),
        ("src/main.rs", "fn main() {}\n"),
        ("inner/Cargo.toml", &inner),
        ("inner/src/lib.rs", "pub fn run() {}\n"),
        ("inner/deep/Cargo.toml", &deep),
        ("inner/deep/src/lib.rs", "pub fn run() {}\n"),
    ])
}

/// Decisions 11 and 12, nested in nested: each file is governed by the innermost nested app
/// whose root holds it. A hidden layer of the root file absorbs only the manifests it
/// selects, so the inner workspace is then a nested app of the root scope; an authored root
/// above both absorbs both.
#[test]
fn a_nested_app_inside_another_and_what_absorbs_each() {
    let shot = nested_in_nested();
    let (data, layers) = evaluated(ALL, &shot);
    assert_eq!(
        apps(&data),
        [
            app("outer", "Cargo.toml"),
            app("inner", "inner/Cargo.toml"),
            app("deep", "inner/deep/Cargo.toml"),
        ]
    );
    assert_eq!(layer(&layers, "inner/src/lib.rs"), Some("inner"));
    assert_eq!(layer(&layers, "inner/deep/src/lib.rs"), Some("inner/deep"));

    // A hidden layer that selects only the outer nested manifest.
    let hidden = format!(
        "{ALL}[layers.tools]\norder = 2\ndisplay = \"hidden\"\npaths = [\"inner/Cargo.toml\", \"inner/src/**\"]\n"
    );
    let (data, layers) = evaluated(&hidden, &shot);
    assert_eq!(
        apps(&data),
        [
            app("outer", "Cargo.toml"),
            app("deep", "inner/deep/Cargo.toml")
        ]
    );
    assert_eq!(layer(&layers, "inner/src/lib.rs"), Some("tools"));
    assert_eq!(layer(&layers, "inner/deep/src/lib.rs"), Some("inner/deep"));

    // An authored root above both absorbs both.
    let authored = "version = 1\n[apps.both]\nroots = [\"inner\"]\n[layers.all]\napp = \"both\"\norder = 1\npaths = [\"inner/**\"]\n[layers.top]\napp = \"outer\"\norder = 1\npaths = [\"src/**\"]\n";
    let (data, layers) = evaluated(authored, &shot);
    assert_eq!(
        apps(&data),
        [("both".to_owned(), Value::Null), app("outer", "Cargo.toml")]
    );
    assert_eq!(layer(&layers, "inner/src/lib.rs"), Some("all"));
    assert_eq!(layer(&layers, "inner/deep/src/lib.rs"), Some("all"));
}

/// Decision 11: a hidden layer of the root file that selects the nested manifest absorbs the
/// workspace (#783). It is then plain files of the root scope: its member detects no app,
/// and the hidden layer drops the npm manifest under it, as on main.
#[test]
fn a_hidden_layer_absorbs_a_nested_workspace() {
    let shot = checkout(PROVED, "", "");
    let text =
        format!("{ALL}[layers.tooling]\norder = 2\ndisplay = \"hidden\"\npaths = [\"inner/**\"]\n");
    let (data, layers) = evaluated(&text, &shot);
    assert_eq!(apps(&data), [app("outer", "Cargo.toml")]);
    assert_eq!(layer(&layers, "inner/src/lib.rs"), Some("tooling"));
}

/// Decision 11: an authored app of the root file with a root at or above the nested root
/// absorbs it (#794).
#[test]
fn an_authored_root_at_or_above_absorbs_a_nested_workspace() {
    let shot = checkout(PROVED, "", "");
    for root in ["inner", "."] {
        let text = format!("version = 1\n[apps.mine]\nroots = [\"{root}\"]\n");
        let (data, _) = evaluated(&text, &shot);
        let names: Vec<String> = apps(&data).into_iter().map(|(name, _)| name).collect();
        assert!(!names.contains(&"inner".to_owned()), "{root}: {names:?}");
        assert_eq!(names[0], "mine", "{root}");
    }
}

/// Decision 13: a reference from the outer app into the nested one, here the #1271 import
/// of a `path` dependency, is a pair between two apps: `unknown` with `cross_app` unless the
/// source's app declares `may_use` of the nested app's layer.
#[test]
fn a_reference_into_a_nested_app_is_cross_app_unless_may_use() {
    let shot = checkout(PROVED, "[dependencies]\ninner = { path = \"inner\" }\n", "");
    let (data, _) = evaluated(ALL, &shot);
    let row = super::access_tests::row(&data, "$layers", "src/lib.rs", "inner/src/lib.rs");
    assert_eq!(
        (&row["status"], &row["unresolved"], &row["destinationLayer"]),
        (&json!("unknown"), &json!(["cross_app"]), &json!("inner"))
    );
    assert_eq!(data["counts"]["deviates"], 0);
    // `rules for` previews the same verdicts, in both directions, with the nested app's
    // real identity.
    let manifests = shot.manifests.clone();
    let preview = |text: &str, path: &str| -> Value {
        let facts = [PathFacts {
            path: path.into(),
            stored: None,
        }];
        rules_for(&parse(text).unwrap(), &facts, &manifests, &mut || Ok(())).unwrap()["paths"][0]
            .clone()
    };
    let root = preview(ALL, "src/lib.rs");
    assert_eq!(
        root["references"],
        json!([{"status":"conforms","key":"same_layer","layers":["all"]},
            {"status":"unknown","key":"cross_app","layers":["inner"]}])
    );
    let nested = preview(ALL, "inner/src/lib.rs");
    assert_eq!(
        (&nested["layer"]["name"], &nested["layer"]["app"]),
        (&json!("inner"), &json!("inner"))
    );
    assert_eq!(
        nested["references"],
        json!([{"status":"conforms","key":"same_layer","layers":["inner"]},
            {"status":"unknown","key":"cross_app","layers":["all"]}])
    );
    let declared = "version = 1\n[apps.core]\nroots = [\"src\"]\nmay_use = { inner = [\"inner\"] }\n[layers.all]\napp = \"core\"\norder = 1\npaths = [\"src/**\"]\n";
    let (data, _) = evaluated(declared, &shot);
    let row = super::access_tests::row(&data, "$layers", "src/lib.rs", "inner/src/lib.rs");
    assert_eq!(
        (&row["status"], &row["unresolved"]),
        (&json!("conforms"), &json!([]))
    );
    let root = preview(declared, "src/lib.rs");
    assert_eq!(
        root["references"],
        json!([{"status":"conforms","key":"may_use","layers":["inner"]},
            {"status":"conforms","key":"same_layer","layers":["all"]}])
    );
    // A nested app declares no `may_use` without a rules file of its own: the reverse stays
    // `cross_app`.
    let nested = preview(declared, "inner/src/lib.rs");
    assert_eq!(
        nested["references"],
        json!([{"status":"conforms","key":"same_layer","layers":["inner"]},
            {"status":"unknown","key":"cross_app","layers":["all"]}])
    );
}

/// Decision 13 and the layer-protection exception: a nested source's #1271 import into a
/// root layer is a cross-app pair under `$layers`, and a root access rule that protects that
/// layer still judges it.
#[test]
fn a_root_access_rule_judges_a_nested_import_into_its_layer() {
    let shot = checkout(PROVED, "", "[dependencies]\nouter = { path = \"..\" }\n");
    let text = format!(
        "{ALL}[[access_rules]]\nid = \"guard\"\nselect = [{{ layer = \"all\" }}]\nallow_only_from = [\"src/**\"]\n"
    );
    let (data, _) = evaluated(&text, &shot);
    let row = super::access_tests::row(&data, "$layers", "inner/src/lib.rs", "src/lib.rs");
    assert_eq!(
        (&row["status"], &row["unresolved"]),
        (&json!("unknown"), &json!(["cross_app"]))
    );
    assert_eq!(
        rows(&data, "instances", "guard"),
        [(
            "inner/src/lib.rs".to_owned(),
            "src/lib.rs".to_owned(),
            "deviates".to_owned()
        )]
    );
}

/// A root-file layer with the name of a nested app's implicit layer is a located
/// `ambiguity` error.
#[test]
fn a_root_layer_named_like_an_implicit_layer_is_ambiguous() {
    let shot = checkout(PROVED, "", "");
    let text = format!("{ALL}[layers.inner]\norder = 2\npaths = [\"srv/**\"]\n");
    let config = parse(&text).unwrap();
    let error = prepare(&config, &shot, &mut || Ok(())).err().unwrap();
    let d = diagnostic(&error).unwrap();
    assert_eq!(
        (d["kind"].as_str(), d["line"].as_u64()),
        (Some("ambiguity"), Some(5))
    );
}

const SERVER: &str = r#"
const express = require("express");
const app = express();
app.get("/api/items/:id", h);
function h() {}
"#;
const CENTRALIZE: &str = "version = 1\n[layers.all]\norder = 1\npaths = [\"**\"]\n[[centralize]]\nid = \"one-owner\"\nresources = [\"endpoint\"]\nowner = \"file\"\naccess = \"any\"\n";
/// A hidden layer that absorbs `inner`.
const ABSORB: &str = "[layers.tools]\norder = 2\ndisplay = \"hidden\"\npaths = [\"inner/**\"]\n";

fn client(name: &str) -> String {
    format!(
        "use reqwest::Client;\npub async fn {name}(client: &Client, id: u32) {{ client.get(format!(\"/api/items/{{}}\", id)).send().await; }}\n"
    )
}

/// An outer `src/client.rs` and a nested `inner/src/lib.rs` that each call one endpoint
/// through `reqwest`.
fn two_callers() -> Snapshot {
    let outer = package("outer", "[dependencies]\nreqwest = \"0.12\"\n");
    let inner = package("inner", "[workspace]\n[dependencies]\nreqwest = \"0.12\"\n");
    snapshot(&[
        ("srv/app.js", SERVER),
        ("Cargo.toml", &outer),
        ("src/lib.rs", "mod client;\n"),
        ("src/client.rs", &client("outer")),
        ("inner/Cargo.toml", &inner),
        ("inner/src/lib.rs", &client("inner")),
    ])
}

/// The `one-owner` rows as (source path, status, owners).
fn owners(data: &Value) -> Vec<(String, String, Value)> {
    data["instances"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["rule"] == "one-owner")
        .map(|row| {
            (
                row["target"]["path"].as_str().unwrap().to_owned(),
                row["status"].as_str().unwrap().to_owned(),
                row["owners"].clone(),
            )
        })
        .collect()
}

/// The root file's `[[centralize]]` counts the owners of its own scope: a client call in a
/// nested app is no owner, and gives no row. With the workspace absorbed it is the root
/// scope's, an owner, and the outer row deviates, as slice 1 left it.
#[test]
fn root_centralize_stops_at_a_nested_app() {
    let shot = two_callers();
    assert_eq!(
        owners(&check(CENTRALIZE, &shot)),
        [("src/client.rs".to_owned(), "conforms".to_owned(), json!(1))]
    );
    let mut absorbed = owners(&check(&format!("{CENTRALIZE}{ABSORB}"), &shot));
    absorbed.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        absorbed,
        [
            (
                "inner/src/lib.rs".to_owned(),
                "deviates".to_owned(),
                json!(2)
            ),
            ("src/client.rs".to_owned(), "deviates".to_owned(), json!(2)),
        ]
    );
}

/// The root file's deny list judges the external edges of its own scope only.
#[test]
fn root_deny_list_stops_at_a_nested_app() {
    let shot = two_callers();
    let deny = "version = 1\n[layers.all]\norder = 1\npaths = [\"**\"]\n[external_policy]\ndeny = [{ language = \"rust\", package = \"reqwest\", stdlib = false }]\n";
    let sources = |text: &str| -> Vec<String> {
        let mut found: Vec<String> = rows(&check(text, &shot), "instances", "$external")
            .into_iter()
            .map(|(source, _, _)| source)
            .collect();
        found.sort();
        found
    };
    assert_eq!(sources(deny), ["src/client.rs"]);
    assert_eq!(
        sources(&format!("{deny}{ABSORB}")),
        ["inner/src/lib.rs", "src/client.rs"]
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
/// An authored app at `.`, which absorbs every nested workspace.
const WHOLE: &str = "[apps.whole]\nroots = [\".\"]\n";

/// A member `app` of the checkout's root and a nested workspace package `gen`, each
/// declaring `axum`.
fn two_declarers() -> Snapshot {
    let app = package("app", "[dependencies]\naxum = \"0.7\"\n");
    let generator = package("gen", "[workspace]\n[dependencies]\naxum = \"0.7\"\n");
    snapshot(&[
        ("Cargo.toml", "[workspace]\nmembers = [\"crates/app\"]\n"),
        ("crates/app/Cargo.toml", &app),
        ("crates/app/src/lib.rs", "pub fn run() {}\n"),
        ("tools/gen/Cargo.toml", &generator),
        ("tools/gen/src/lib.rs", "pub fn run() {}\n"),
    ])
}

/// The check's rows of `rule` as (source, status), or the kind of its located error.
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

/// The root file's #1269 declaration policy checks the members of its own scope: a
/// `declare_only_in` name that names only a nested app's member is a `reference` error, and
/// a `deny` with `declarations = true` does not judge that member. Absorbed, the member is
/// the root scope's again.
#[test]
fn root_declaration_policy_stops_at_a_nested_app() {
    let shot = two_declarers();
    assert_eq!(
        outcome(ONLY_IN, &shot, "axum-only-in-gen"),
        Err("reference".to_owned())
    );
    assert_eq!(
        outcome(&format!("{ONLY_IN}{WHOLE}"), &shot, "axum-only-in-gen"),
        Ok(pairs(&[
            ("crates/app/src/lib.rs", "deviates"),
            ("tools/gen/src/lib.rs", "conforms"),
        ]))
    );
    assert_eq!(
        outcome(DENY, &shot, DECLARATIONS),
        Ok(pairs(&[("crates/app/src/lib.rs", "deviates")]))
    );
    assert_eq!(
        outcome(&format!("{DENY}{WHOLE}"), &shot, DECLARATIONS),
        Ok(pairs(&[
            ("crates/app/src/lib.rs", "deviates"),
            ("tools/gen/src/lib.rs", "deviates"),
        ]))
    );
}

/// The root file's `unassigned = "forbid"` counts the files of its own scope: a nested app's
/// files are assigned to its implicit layer. Absorbed, they are in no layer.
#[test]
fn root_unassigned_stops_at_a_nested_app() {
    let shot = checkout(PROVED, "", "");
    let text = "version = 1\n[layer_policy]\nunassigned = \"forbid\"\n[layers.src]\norder = 1\npaths = [\"src/**\", \"srv/**\"]\n";
    let unassigned = |text: &str| -> Vec<String> {
        let mut found: Vec<String> = rows(&check(text, &shot), "instances", "$unassigned")
            .into_iter()
            .map(|(source, _, _)| source)
            .collect();
        found.sort();
        found
    };
    assert_eq!(unassigned(text), Vec::<String>::new());
    let absorbed = unassigned(&format!("{text}{WHOLE}"));
    assert!(
        absorbed.contains(&"inner/src/lib.rs".to_owned()),
        "{absorbed:?}"
    );
}

/// `rules for` answers a path under a nested app with that app's implicit layer, from the
/// rules file and the head's manifests alone; absorbed, with the root file's layer.
#[test]
fn rules_for_a_nested_path() {
    let outer = package("outer", "");
    let inner = package("inner", "[workspace]\n");
    let files = [
        ("Cargo.toml", outer.as_str()),
        ("inner/Cargo.toml", inner.as_str()),
    ];
    let manifests = manifests("set", &files);
    let facts = [PathFacts {
        path: "inner/src/lib.rs".into(),
        stored: None,
    }];
    let answer = rules_for(&parse(ALL).unwrap(), &facts, &manifests, &mut || Ok(())).unwrap();
    let path = &answer["paths"][0];
    assert_eq!(path["layer"]["name"], "inner");
    assert_eq!(path["layer"]["app"], "inner");
    assert_eq!(
        path["references"],
        json!([{"status":"conforms","key":"same_layer","layers":["inner"]},
            {"status":"unknown","key":"cross_app","layers":["all"]}])
    );
    let absorbed =
        format!("{ALL}[layers.tooling]\norder = 2\ndisplay = \"hidden\"\npaths = [\"inner/**\"]\n");
    let answer = rules_for(&parse(&absorbed).unwrap(), &facts, &manifests, &mut || {
        Ok(())
    })
    .unwrap();
    assert_eq!(answer["paths"][0]["layer"]["name"], "tooling");
}

/// Review of #1634: eligibility is the proof's alone (decision 9). The root's legacy member
/// patterns match `tools/inner`, but its `exclude = ["tools"]` leaves every descendant of
/// `tools` to the resolver, which proves `tools/inner` as a nested root. It is a nested app,
/// so neither it nor the npm package under it counts among the root scope's apps.
#[test]
fn the_proof_decides_eligibility_over_the_legacy_member_patterns() {
    let root = package(
        "outer",
        "[workspace]\nmembers = [\"tools/*\"]\nexclude = [\"tools\"]\n",
    );
    let inner = package("inner", "[workspace]\n");
    let shot = snapshot(&[
        ("Cargo.toml", &root),
        ("src/main.rs", "fn main() {}\n"),
        ("tools/inner/Cargo.toml", &inner),
        ("tools/inner/src/main.rs", "fn main() {}\n"),
        ("tools/inner/web/package.json", "{\"name\":\"web\"}\n"),
        ("tools/inner/web/app.js", "function app() {}\n"),
    ]);
    let (data, layers) = evaluated(ALL, &shot);
    assert_eq!(
        apps(&data),
        [
            app("outer", "Cargo.toml"),
            app("inner", "tools/inner/Cargo.toml")
        ]
    );
    assert_eq!(
        layer(&layers, "tools/inner/src/main.rs"),
        Some("tools/inner")
    );
    assert_eq!(
        layer(&layers, "tools/inner/web/app.js"),
        Some("tools/inner")
    );
}

/// Review of #1634: absorption is decided outside in (decision 11). Once `inner` is a nested
/// app, it alone governs `inner/deep`, so root patterns that would tie on
/// `inner/deep/Cargo.toml` are never matched there: check and `rules for` both answer.
#[test]
fn root_patterns_never_judge_a_manifest_a_nested_app_governs() {
    let shot = nested_in_nested();
    let text = "version = 1\n[layers.a]\norder = 1\npaths = [\"inner/deep/**\"]\n[layers.b]\norder = 2\npaths = [\"**/deep/Cargo.toml\"]\n[layers.top]\norder = 3\npaths = [\"src/**\"]\n";
    let (data, layers) = evaluated(text, &shot);
    assert_eq!(
        apps(&data),
        [
            app("outer", "Cargo.toml"),
            app("inner", "inner/Cargo.toml"),
            app("deep", "inner/deep/Cargo.toml"),
        ]
    );
    assert_eq!(layer(&layers, "inner/deep/src/lib.rs"), Some("inner/deep"));
    let manifests = shot.manifests.clone();
    let facts = [PathFacts {
        path: "inner/deep/src/lib.rs".into(),
        stored: None,
    }];
    let answer = rules_for(&parse(text).unwrap(), &facts, &manifests, &mut || Ok(())).unwrap();
    assert_eq!(answer["paths"][0]["layer"]["name"], "inner/deep");
}

/// Review of #1634: `rules for` rejects a root layer named like a nested app's implicit layer
/// with the same located `ambiguity` error as the check.
#[test]
fn rules_for_rejects_a_root_layer_named_like_an_implicit_layer() {
    let outer = package("outer", "");
    let inner = package("inner", "[workspace]\n");
    let files = [
        ("Cargo.toml", outer.as_str()),
        ("inner/Cargo.toml", inner.as_str()),
    ];
    let manifests = manifests("set", &files);
    let facts = [PathFacts {
        path: "inner/src/main.rs".into(),
        stored: None,
    }];
    let text = format!("{ALL}[layers.inner]\norder = 2\npaths = [\"srv/**\"]\n");
    let error = rules_for(&parse(&text).unwrap(), &facts, &manifests, &mut || Ok(()))
        .err()
        .unwrap();
    let d = diagnostic(&error).unwrap();
    assert_eq!(d["kind"], "ambiguity");
    assert_eq!(d["line"], 5);
}

/// Review of #1634, round two: `rules for` judges only the nested app candidates' manifests.
/// An ordinary `legacy/Cargo.toml` whose root layers tie cannot change the scope of a path,
/// so `rules for` answers for the nested path as it answers without the nested app.
#[test]
fn rules_for_judges_no_ordinary_manifest() {
    let outer = package("outer", "");
    let inner = package("inner", "[workspace]\n");
    let legacy = package("legacy", "");
    let text = "version = 1\n[layers.a]\norder = 1\npaths = [\"legacy/**\"]\n[layers.b]\norder = 2\npaths = [\"**/legacy/Cargo.toml\"]\n[layers.top]\norder = 3\npaths = [\"src/**\"]\n";
    let config = parse(text).unwrap();
    let ask = |path: &str, files: &[(&str, &str)]| {
        let facts = [PathFacts {
            path: path.into(),
            stored: None,
        }];
        rules_for(&config, &facts, &manifests("set", files), &mut || Ok(()))
    };
    let with_inner = [
        ("Cargo.toml", outer.as_str()),
        ("inner/Cargo.toml", inner.as_str()),
        ("legacy/Cargo.toml", legacy.as_str()),
    ];
    let answer = ask("inner/src/main.rs", &with_inner).unwrap();
    assert_eq!(answer["paths"][0]["layer"]["name"], "inner");
    let answer = ask("src/main.rs", &with_inner).unwrap();
    assert_eq!(answer["paths"][0]["layer"]["name"], "top");
    // The control: the same rules and ordinary manifest with no nested app.
    let without = [
        ("Cargo.toml", outer.as_str()),
        ("legacy/Cargo.toml", legacy.as_str()),
    ];
    let answer = ask("src/main.rs", &without).unwrap();
    assert_eq!(answer["paths"][0]["layer"]["name"], "top");
}

/// Review of #1634, round four: each `rules for` verdict group lists its layers in name order
/// (#1376), root-file and implicit layers alike.
#[test]
fn rules_for_groups_list_layers_in_name_order() {
    let outer = package("outer", "");
    let workspace = |name: &str| package(name, "[workspace]\n");
    let (alpha, beta) = (workspace("alpha"), workspace("beta"));
    let facts = |path: &str| {
        [PathFacts {
            path: path.into(),
            stored: None,
        }]
    };
    // A nested source: another nested app `beta` and a root layer `zeta` in one group.
    let files = [
        ("Cargo.toml", outer.as_str()),
        ("alpha/Cargo.toml", alpha.as_str()),
        ("beta/Cargo.toml", beta.as_str()),
    ];
    let config = parse("version = 1\n[layers.zeta]\norder = 1\npaths = [\"src/**\"]\n").unwrap();
    let answer = rules_for(
        &config,
        &facts("alpha/src/lib.rs"),
        &manifests("set", &files),
        &mut || Ok(()),
    )
    .unwrap();
    assert_eq!(
        answer["paths"][0]["references"],
        json!([{"status":"conforms","key":"same_layer","layers":["alpha"]},
            {"status":"unknown","key":"cross_app","layers":["beta","zeta"]}])
    );
    // A root source: two nested apps whose manifest order is not their name order
    // (`tool-x/Cargo.toml` sorts before `tool/Cargo.toml`), and a root layer between them.
    let (tool, tool_x) = (workspace("tool"), workspace("tool-x"));
    let files = [
        ("Cargo.toml", outer.as_str()),
        ("tool/Cargo.toml", tool.as_str()),
        ("tool-x/Cargo.toml", tool_x.as_str()),
    ];
    let config = parse("version = 1\n[layers.tool-m]\norder = 1\npaths = [\"src/**\"]\n").unwrap();
    let answer = rules_for(
        &config,
        &facts("src/lib.rs"),
        &manifests("set", &files),
        &mut || Ok(()),
    )
    .unwrap();
    assert_eq!(
        answer["paths"][0]["references"],
        json!([{"status":"conforms","key":"same_layer","layers":["tool-m"]},
            {"status":"unknown","key":"cross_app","layers":["tool","tool-x"]}])
    );
}
