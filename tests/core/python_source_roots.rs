//! Python packages under declared source roots of the captured root `pyproject.toml` (#771).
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

const WORKSPACE: &str = "[project]\nname = 'core'\n[tool.uv.workspace]\nmembers = ['plugins/x']\n";
// The plugin is ordered above core: core must never import it. The root and the plugin
// `pyproject.toml` are both Python apps (#807), so the layers name one app, the root `core`,
// whose root `.` contains both, and their order is compared.
const RULES: &str = r#"version = 1
[layers.plugin]
app = "core"
order = 1
paths = ["plugins/x/**"]
[layers.core]
app = "core"
order = 2
paths = ["core/**"]
"#;

fn fixture(files: &[(&str, &str)]) -> (tempfile::TempDir, tempfile::TempDir, Store, IndexPin) {
    let state = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    for (path, text) in [
        ("core/__init__.py", ""),
        ("core/app.py", "from plugin_x.feature import run\n"),
        ("plugins/x/pyproject.toml", "[project]\nname = 'plugin-x'\n"),
        ("plugins/x/plugin_x/__init__.py", ""),
        (
            "plugins/x/plugin_x/feature.py",
            "from core.app import run as core_run\nfrom .helper import help\ndef run():\n    pass\n",
        ),
        ("plugins/x/plugin_x/helper.py", "def help():\n    pass\n"),
        (".trellis/rules.toml", RULES),
    ]
    .iter()
    .chain(files)
    {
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
fn read(store: &Store, kind: &str, pin: IndexPin) -> Value {
    let response = store.evidence_response().unwrap();
    let value = response
        .architecture_response(kind, &json!({"expectedBasis":pin}), &mut || Ok(()))
        .unwrap();
    response.finish(value).unwrap()
}
fn has_edge(data: &Value, source: &str, target: &str) -> bool {
    data["production"]
        .as_array()
        .unwrap()
        .iter()
        .any(|edge| edge["source"]["path"] == source && edge["target"]["path"] == target)
}
fn unresolved<'a>(data: &'a Value, source: &str, spelling: &str) -> Option<&'a Value> {
    data["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["source"]["path"] == source && row["site"]["spelling"] == spelling)
}
fn layer_status(checked: &Value, source: &str, target: &str) -> Option<Value> {
    checked["instances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| {
            row["rule"] == "$layers"
                && row["target"]["path"] == source
                && row["destination"]["path"] == target
        })
        .map(|row| row["status"].clone())
}

#[test]
fn declared_workspace_member_root_resolves_nested_package_and_upward_edge_deviates() {
    let (_state, _root, store, pin) = fixture(&[("pyproject.toml", WORKSPACE)]);
    let data = read(&store, "references", pin);
    assert!(
        has_edge(&data, "core/app.py", "plugins/x/plugin_x/feature.py"),
        "{data}"
    );
    assert!(unresolved(&data, "core/app.py", "plugin_x.feature").is_none());
    // The member's own absolute and relative imports keep resolving.
    assert!(has_edge(
        &data,
        "plugins/x/plugin_x/feature.py",
        "core/app.py"
    ));
    assert!(has_edge(
        &data,
        "plugins/x/plugin_x/feature.py",
        "plugins/x/plugin_x/helper.py"
    ));
    let checked = read(&store, "check", pin);
    assert_eq!(
        layer_status(&checked, "core/app.py", "plugins/x/plugin_x/feature.py"),
        Some(json!("deviates")),
        "{checked}"
    );
    assert_eq!(
        layer_status(&checked, "plugins/x/plugin_x/feature.py", "core/app.py"),
        Some(json!("conforms")),
        "{checked}"
    );
}

#[test]
fn same_module_under_two_roots_stays_unknown() {
    let (_state, _root, store, pin) = fixture(&[
        ("pyproject.toml", WORKSPACE),
        ("plugin_x/__init__.py", ""),
        ("plugin_x/feature.py", "def run():\n    pass\n"),
    ]);
    let data = read(&store, "references", pin);
    assert!(!has_edge(
        &data,
        "core/app.py",
        "plugins/x/plugin_x/feature.py"
    ));
    assert!(!has_edge(&data, "core/app.py", "plugin_x/feature.py"));
    let row = unresolved(&data, "core/app.py", "plugin_x.feature").expect("unknown site");
    assert_eq!(row["reason"], "module_path_ambiguous", "{row}");
}

#[test]
fn nested_file_without_a_proved_package_under_its_root_does_not_compete() {
    // `plugins/x/shared/` has no `__init__.py`, so `shared.util` there is not a module.
    let (_state, _root, store, pin) = fixture(&[
        ("pyproject.toml", WORKSPACE),
        ("core/app.py", "from shared.util import run\n"),
        ("shared/__init__.py", ""),
        ("shared/util.py", "def run():\n    pass\n"),
        ("plugins/x/shared/util.py", "def run():\n    pass\n"),
    ]);
    let data = read(&store, "references", pin);
    assert!(has_edge(&data, "core/app.py", "shared/util.py"), "{data}");
    assert!(unresolved(&data, "core/app.py", "shared.util").is_none());
}

#[test]
fn filtered_wildcard_through_an_overlapping_root_keeps_its_intermediate_proof() {
    // `src/pkg/mod.py` is proved both as `src.pkg.mod` and, under the `src` root, as
    // `pkg.mod`: it has no unique membership, but the import route still proves it.
    let (_state, _root, store, pin) = fixture(&[
        (
            "pyproject.toml",
            "[project]\nname = 'core'\n[tool.setuptools]\npackage-dir = { \"\" = \"src\" }\n",
        ),
        ("src/__init__.py", ""),
        ("src/pkg/__init__.py", ""),
        ("src/pkg/mod.py", "from shared import run\n"),
        ("shared.py", "def run():\n    pass\n"),
        ("use.py", "from pkg.mod import *\n"),
    ]);
    let response = store.evidence_response().unwrap();
    let value = response
        .architecture_response(
            "references",
            &json!({"expectedBasis":pin,"paths":["use.py"]}),
            &mut || Ok(()),
        )
        .unwrap();
    let data = response.finish(value).unwrap();
    assert!(has_edge(&data, "use.py", "shared.py"), "{data}");
    let modules: Vec<_> = data["modules"]
        .as_array()
        .unwrap()
        .iter()
        .map(|module| module["identity"]["path"].as_str().unwrap())
        .collect();
    for path in ["src/pkg/__init__.py", "src/pkg/mod.py"] {
        assert!(modules.contains(&path), "{path} missing from {modules:?}");
    }
}

#[test]
fn nested_pyproject_without_a_declaring_root_stays_unknown() {
    let (_state, _root, store, pin) = fixture(&[("pyproject.toml", "[project]\nname = 'core'\n")]);
    let data = read(&store, "references", pin);
    assert!(!has_edge(
        &data,
        "core/app.py",
        "plugins/x/plugin_x/feature.py"
    ));
    let row = unresolved(&data, "core/app.py", "plugin_x.feature").expect("unknown site");
    assert_eq!(row["reason"], "module_path_not_indexed", "{row}");
    let checked = read(&store, "check", pin);
    assert_eq!(
        layer_status(&checked, "core/app.py", "plugins/x/plugin_x/feature.py"),
        None
    );
}

/// #1956: `from shop import web` is judged on the submodule, whatever layer the package's
/// initializer is in, and a name nothing proves gives an unknown, never a deviation.
#[test]
fn layers_judge_the_imported_submodule_not_its_package() {
    for shared in [
        "",
        "[layers.shared]\norder = 3\npaths = [\"shop/__init__.py\"]\n",
    ] {
        let rules = format!(
            "version = 1\n[layers.web]\norder = 1\npaths = [\"shop/web/**\"]\n[layers.base]\norder = 2\npaths = [\"shop/base.py\", \"shop/other.py\"]\n{shared}"
        );
        let (_state, _root, store, pin) = fixture(&[
            ("shop/__init__.py", ""),
            ("shop/web/__init__.py", ""),
            ("shop/base.py", "from shop import web\n"),
            ("shop/other.py", "from . import missing\n"),
            (".trellis/rules.toml", &rules),
        ]);
        let checked = read(&store, "check", pin);
        assert_eq!(
            layer_status(&checked, "shop/base.py", "shop/web/__init__.py"),
            Some(json!("deviates")),
            "{checked}"
        );
        assert_eq!(
            layer_status(&checked, "shop/base.py", "shop/__init__.py"),
            None,
            "{checked}"
        );
        let other: Vec<_> = checked["instances"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["rule"] == "$layers" && row["target"]["path"] == "shop/other.py")
            .map(|row| row["status"].as_str().unwrap())
            .collect();
        assert_eq!(other, ["unknown"], "{checked}");
    }
}
