//! #1569, slice 4: `trellis rules check` and `trellis rules for` read a nested app's own
//! `.trellis/rules.toml` beside the root file, and so do the browser's Architecture summary
//! and the workbench metrics population.
#![cfg(feature = "test-support")]
use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::Command,
    sync::{Arc, atomic::AtomicBool},
};
use trellis::{
    indexer::{IndexOptions, index_workspace_bundle},
    metrics_read::MetricsOptions,
    model::{CancelFlag, IndexPin},
    store::Store,
};

fn write(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn cli(home: &Path, root: &Path, args: &[&str]) -> Command {
    let mut command = trellis::testing::owned(Command::new(env!("CARGO_BIN_EXE_trellis")));
    command
        .env("HOME", home)
        .env_remove("XDG_CACHE_HOME")
        .env_remove("XDG_DATA_HOME")
        .env(crate::child::DAEMON_STDERR, home.join("daemon.stderr"))
        .args(args)
        .arg("--workspace")
        .arg(root);
    command
}

#[test]
fn rules_check_and_rules_for_read_a_nested_rules_file() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    fs::create_dir(&home).unwrap();
    let root = temp.path().join("project");
    let package = |name: &str, tables: &str| {
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n{tables}")
    };
    write(&root, "Cargo.toml", &package("outer", ""));
    write(&root, "src/main.rs", "fn main() {}\n");
    write(
        &root,
        "inner/Cargo.toml",
        &package("inner", "[workspace]\n"),
    );
    write(
        &root,
        "inner/src/lib.rs",
        "pub mod a;\npub fn run() {\n    a::go();\n}\n",
    );
    write(&root, "inner/src/a.rs", "pub fn go() {}\n");
    write(
        &root,
        ".trellis/rules.toml",
        "version = 1\n[layers.all]\norder = 1\npaths = [\"**\"]\n",
    );
    write(
        &root,
        "inner/.trellis/rules.toml",
        "version = 1\n[layers.api]\norder = 1\npaths = [\"src/lib.rs\"]\n\
         [layers.core]\norder = 2\npaths = [\"src/a.rs\"]\n",
    );
    crate::child::run_cli_json(&mut cli(&home, &root, &["index"]), "index");
    let reply = crate::child::run_cli_json(
        &mut cli(&home, &root, &["rules", "check", "--format", "json"]),
        "rules check",
    );
    let data = &reply["payload"];
    let pair = data["instances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["target"]["path"] == "inner/src/lib.rs" && row["rule"] == "$layers")
        .unwrap_or_else(|| panic!("{reply}"));
    assert_eq!(
        (
            &pair["sourceLayer"],
            &pair["destinationLayer"],
            &pair["status"]
        ),
        (
            &serde_json::json!("inner:api"),
            &serde_json::json!("inner:core"),
            &serde_json::json!("conforms")
        )
    );
    let reply = crate::child::run_cli_json(
        &mut cli(
            &home,
            &root,
            &[
                "rules",
                "for",
                "--format",
                "json",
                "--path",
                "inner/src/a.rs",
            ],
        ),
        "rules for",
    );
    let path = &reply["payload"]["paths"][0];
    assert_eq!(path["layer"]["name"], "inner:core", "{reply}");
    assert_eq!(path["scope"]["rulesFile"], "inner/.trellis/rules.toml");
}

fn package(name: &str, tables: &str) -> String {
    format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n{tables}")
}

/// An outer package and a nested workspace `inner`, published, with the rules files
/// `rules` written beside them.
fn published(rules: &[(&str, &str)]) -> (tempfile::TempDir, tempfile::TempDir, Store, IndexPin) {
    let state = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let outer = package("outer", "");
    let inner = package("inner", "[workspace]\n");
    for (path, text) in [
        ("Cargo.toml", outer.as_str()),
        (
            "src/main.rs",
            "mod tool;\nfn main() {\n    tool::run();\n}\n",
        ),
        ("src/tool.rs", "pub fn run() {}\n"),
        ("inner/Cargo.toml", inner.as_str()),
        (
            "inner/src/lib.rs",
            "pub mod hidden;\npub fn run() {\n    hidden::go();\n}\n",
        ),
        ("inner/src/hidden.rs", "pub fn go() {}\n"),
    ]
    .into_iter()
    .chain(rules.iter().copied())
    {
        write(root.path(), path, text);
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

const NESTED: &str = "inner/.trellis/rules.toml";
const INNER_LAYERS: &str = "version = 1\n[layers.visible]\norder = 1\npaths = [\"src/lib.rs\"]\n\
[layers.tooling]\norder = 2\ndisplay = \"hidden\"\npaths = [\"src/hidden.rs\"]\n";

/// The browser's Architecture summary at `pin`.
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

fn names(layers: &Value) -> Vec<String> {
    layers
        .as_array()
        .unwrap()
        .iter()
        .map(|layer| layer["name"].as_str().unwrap().to_owned())
        .collect()
}

/// The summary lists every layer its modules name, the nested file's included, and a nested
/// file's layers alone open it when the root file declares none.
#[test]
fn the_architecture_summary_lists_the_nested_layers() {
    let root = "version = 1\n[layers.rest]\norder = 1\npaths = [\"src/**\"]\n";
    let (_state, _root, store, pin) =
        published(&[(".trellis/rules.toml", root), (NESTED, INNER_LAYERS)]);
    let data = view(&store, pin);
    assert_eq!(data["state"], "ready", "{data}");
    assert_eq!(
        names(&data["layers"]),
        ["inner:tooling", "inner:visible", "rest"]
    );
    let tooling = &data["layers"][0];
    assert_eq!(tooling["display"], "hidden");
    let modules = data["modules"].as_array().unwrap();
    let layer_of = |path: &str| {
        modules
            .iter()
            .find(|module| module["identity"]["path"] == path)
            .map(|module| module["layer"].clone())
            .unwrap_or_else(|| panic!("{path}: {data}"))
    };
    assert_eq!(layer_of("inner/src/lib.rs"), "inner:visible");
    let (_state, _root, store, pin) = published(&[
        (".trellis/rules.toml", "version = 1\n"),
        (NESTED, INNER_LAYERS),
    ]);
    let data = view(&store, pin);
    assert_eq!(data["state"], "ready", "{data}");
    assert_eq!(names(&data["layers"]), ["inner:tooling", "inner:visible"]);
    assert!(!data["modules"].as_array().unwrap().is_empty(), "{data}");
}

/// The workbench population's declaration count of each path.
fn workbench(store: &Store, pin: IndexPin) -> std::collections::BTreeMap<String, usize> {
    let response = store.evidence_response().unwrap();
    let data = response
        .metrics_at(
            &MetricsOptions {
                pin: Some(pin),
                workbench: true,
                role: "production".into(),
                ..Default::default()
            },
            &mut || Ok(()),
        )
        .unwrap();
    assert!(data.layer_exclusions_warning.is_none());
    let counts = data
        .files
        .iter()
        .map(|file| (file.path.clone(), file.declaration_count))
        .collect();
    response.finish(counts).unwrap()
}

/// The workbench hides a file through the hidden layer of the rules file that governs it, in
/// both directions: a root glob into a nested app hides nothing there, and a nested hidden
/// layer hides its file. A nested app with an implicit layer hides nothing either.
#[test]
fn the_workbench_hides_files_by_their_own_rules_file() {
    let root = "version = 1\n[layers.rest]\norder = 1\npaths = [\"src/main.rs\"]\n\
[layers.root_hidden]\norder = 2\ndisplay = \"hidden\"\npaths = [\"src/tool.rs\", \"inner/src/lib.rs\"]\n";
    let (_state, _root, store, pin) =
        published(&[(".trellis/rules.toml", root), (NESTED, INNER_LAYERS)]);
    let counts = workbench(&store, pin);
    assert_eq!(counts["src/tool.rs"], 0, "{counts:?}");
    assert!(counts["inner/src/lib.rs"] > 0, "{counts:?}");
    assert_eq!(counts["inner/src/hidden.rs"], 0, "{counts:?}");
    let (_state, _root, store, pin) = published(&[(".trellis/rules.toml", root)]);
    let counts = workbench(&store, pin);
    assert_eq!(counts["src/tool.rs"], 0, "{counts:?}");
    assert!(counts["inner/src/lib.rs"] > 0, "{counts:?}");
    assert!(counts["inner/src/hidden.rs"] > 0, "{counts:?}");
}
