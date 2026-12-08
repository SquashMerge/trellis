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
        // Acceptance 4: a test file is judged apart and never fails.
        ("app/web/src/main.test.ts", import),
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
    let tests: Vec<_> = check["testOnly"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["rule"] == "tauri-only-in-ipc")
        .collect();
    assert_eq!(tests.len(), 1, "{check}");
    assert_eq!(tests[0]["target"]["path"], "app/web/src/main.test.ts");
    assert_eq!(tests[0]["status"], "deviates");
    assert_eq!(tests[0]["unresolved"], json!(["test_only"]));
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

#[test]
fn a_judged_call_after_fifty_unjudged_ones_keeps_its_witness() {
    // Prime2's #1474 review: 50 calls that are not judged fill the edge's call sample
    // before its one judged call; check, explain and the MCP sample still show it.
    let mut a = String::from("pub struct X;\nimpl X {\n    pub fn run(&self) {\n");
    for _ in 0..50 {
        a.push_str("        crate::b::f();\n");
    }
    a.push_str("    }\n}\npub fn h() {\n    crate::b::g();\n}\n");
    let (_state, _root, store, pin) = fixture(&[
        ("src/lib.rs", "pub mod a;\npub mod b;\n"),
        ("src/a.rs", &a),
        ("src/b.rs", "pub fn f() {}\npub fn g() {}\n"),
        (
            ".trellis/rules.toml",
            "version = 1\n[layers.l]\norder = 1\npaths = [\"src/**\"]\n[[access_rules]]\nid = \"quiet\"\nselect = [{ layer = \"l\" }]\nwithin = \"forbid_calls\"\n",
        ),
    ]);
    let check = read(&store, "check", json!({"expectedBasis":pin}));
    assert_eq!(
        instances(&check, "quiet"),
        owned(&[("src/a.rs", "src/b.rs", "deviates")])
    );
    // Without producer evidence, the method's calls have no proved caller type.
    assert!(
        check["limitations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|line| line
                .as_str()
                .unwrap()
                .starts_with("Access rules: 0 unresolved references and 50 calls")),
        "{check}"
    );
    let row = check["instances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["rule"] == "quiet")
        .unwrap()
        .clone();
    assert_eq!(row["referenceCount"], 1);
    let evidence = row["evidence"].as_array().unwrap();
    assert_eq!(evidence.len(), 1, "{row}");
    assert_eq!(evidence[0]["spelling"], "crate::b::g");
    let explained = explain(&store, pin, &check, "quiet", "src/a.rs");
    assert_eq!(explained["instances"][0]["evidence"], row["evidence"]);
    let mut payload = check.clone();
    trellis::mcp::architecture::sample_evidence(
        &mut payload,
        trellis::mcp::architecture::CHECK_EVIDENCE_SAMPLE,
    );
    let sampled = payload["instances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["rule"] == "quiet")
        .unwrap();
    assert_eq!(sampled["evidence"].as_array().unwrap().len(), 1);
    assert_eq!(sampled["omittedEvidence"], 0);
}

#[test]
fn a_production_false_layer_of_one_app_may_not_be_reached_from_another() {
    // #1268 acceptance 1, 4 and 5 through a published index, with apps detected from their
    // manifests: app/web is `combine-web`, the checkout root `combined`.
    let import =
        "import { helper } from '../../../spike/helper';\nexport function main() { helper(); }\n";
    let (_state, _root, store, pin) = fixture(&[
        ("package.json", r#"{"name":"combined"}"#),
        ("app/web/package.json", r#"{"name":"combine-web"}"#),
        ("spike/helper.ts", "export function helper() {}\n"),
        (
            "spike/a.ts",
            "import { helper } from './helper';\nexport const a = helper;\n",
        ),
        ("app/web/src/main.ts", import),
        ("app/web/src/main.test.ts", import),
        (
            ".trellis/rules.toml",
            r#"version = 1
[layers.web]
app = "combine-web"
order = 1
paths = ["app/web/**"]
[layers.spike]
app = "combined"
display = "hidden"
production = false
order = 0
paths = ["spike/**"]
"#,
        ),
    ]);
    let check = read(&store, "check", json!({"expectedBasis":pin}));
    assert_eq!(
        instances(&check, "$non_production"),
        owned(&[("app/web/src/main.ts", "spike/helper.ts", "deviates")]),
        "{check}"
    );
    assert_eq!(
        instances(&check, "$layers")
            .into_iter()
            .find(|(source, _, _)| source == "app/web/src/main.ts"),
        Some((
            "app/web/src/main.ts".to_owned(),
            "spike/helper.ts".to_owned(),
            "unknown".to_owned()
        ))
    );
    let tests: Vec<_> = check["testOnly"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["rule"] == "$non_production")
        .collect();
    assert_eq!(tests.len(), 1, "{check}");
    assert_eq!(tests[0]["target"]["path"], "app/web/src/main.test.ts");
    let explained = explain(
        &store,
        pin,
        &check,
        "$non_production",
        "app/web/src/main.ts",
    );
    let rows = explained["instances"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{explained}");
    assert_eq!(rows[0]["destination"]["path"], "spike/helper.ts");
    assert_eq!(rows[0]["status"], "deviates");
}

#[test]
fn rust_absolute_use_access_sites_read_the_extern_prelude() {
    let local = "mod std {}";
    let external = "extern crate std;";
    let bind = "s::net::TcpListener::bind(p)";
    for (edition, root, import, site, selector, matches) in [
        ("2021", "", "use ::std::fs;", "fs::read(p)", "fs", true),
        ("2021", "", "use ::std as s;", bind, "net", true),
        ("2021", local, "use ::std::fs;", "fs::read(p)", "fs", true),
        ("2021", local, "use std::fs;", "fs::read(p)", "fs", false),
        ("2021", local, "use ::std as s;", bind, "net", true),
        ("2021", local, "use std as s;", bind, "net", false),
        ("2021", local, "use ::std::{fs};", "fs::read(p)", "fs", true),
        ("2021", local, "use ::std::{self as s};", bind, "net", true),
        ("2021", local, "use ::{std::fs};", "fs::read(p)", "fs", true),
        (
            "2021",
            local,
            "use ::{std as s};",
            "s::fs::read(p)",
            "fs",
            true,
        ),
        (
            "2015",
            local,
            "use ::{std::fs};",
            "fs::read(p)",
            "fs",
            false,
        ),
        ("2015", local, "use ::{std as s};", bind, "net", false),
        ("2021", "", "use std::fs;", "fs::read(p)", "fs", true),
        ("2021", "", "use std as s;", bind, "net", true),
        ("2015", local, "use ::std::fs;", "fs::read(p)", "fs", false),
        ("2015", local, "use ::std as s;", bind, "net", false),
        (
            "2015",
            external,
            "use ::std::fs;",
            "fs::read(p)",
            "fs",
            true,
        ),
        ("2015", external, "use ::std as s;", bind, "net", true),
        ("2021", local, "", "::std::fs::read(p)", "fs", true),
        ("2015", local, "", "::std::fs::read(p)", "fs", false),
        ("2015", external, "", "::std::fs::read(p)", "fs", true),
    ] {
        let manifest = format!(
            "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\nedition = \"{edition}\"\n"
        );
        let source = format!("{root}\n{import}\nfn f(p: &str) {{ {site}; }}\n");
        let rules = format!(
            r#"version = 1
[layers.core]
order = 1
paths = ["src/lib.rs"]
[[access_rules]]
id = "io"
select = [{{ language = "rust", package = "std", stdlib = true, path = ["{selector}"] }}]
forbid_from = ["core"]
"#
        );
        let (_state, _root, store, pin) = fixture(&[
            ("Cargo.toml", &manifest),
            ("src/lib.rs", &source),
            (".trellis/rules.toml", &rules),
        ]);
        let check = read(&store, "check", json!({"expectedBasis":pin}));
        let found = check["instances"].as_array().unwrap().iter().any(|row| {
            row["rule"] == "io"
                && row["status"] == "deviates"
                && row["evidence"].as_array().unwrap().iter().any(|evidence| {
                    evidence["lines"]["start"] == 3
                        && evidence["spelling"] == site.split('(').next().unwrap()
                })
        });
        assert_eq!(found, matches, "{edition}: {source}\n{check}");
    }
}

#[test]
fn core_does_no_io_through_module_paths_of_std_and_tokio() {
    // #1270: the issue's example, end to end through a published index. Each of `core`,
    // `ports` and `model` uses its forbidden paths in one of the resolver's forms; the adapter
    // may; `tokio::sync` and a `UnixListener` under a `TcpListener` selector match nothing.
    let (_state, _root, store, pin) = fixture(&[
        (
            "Cargo.toml",
            "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\ntokio = \"1\"\n",
        ),
        (
            "src/lib.rs",
            "pub mod core;\npub mod ports;\npub mod model;\npub mod adapters;\n",
        ),
        (
            "src/core.rs",
            "use std::{io, fs};\nuse std::process::Command as Cmd;\npub fn run() -> io::Result<()> {\n    let _ = fs::read(\"x\")?;\n    let _ = Cmd::new(\"ls\");\n    let _ = tokio::sync::Mutex::new(1);\n    Ok(())\n}\n",
        ),
        (
            "src/ports.rs",
            "use std as s;\npub fn listen() {\n    let _ = s::net::TcpListener::bind(\"x\");\n    let _ = ::std::fs::read_to_string(\"y\");\n}\n",
        ),
        (
            "src/model.rs",
            "pub fn open() {\n    let _ = tokio::net::UnixListener::bind(\"x\");\n    let _ = tokio::net::TcpListener::bind(\"y\");\n}\n",
        ),
        (
            "src/adapters.rs",
            "use std::fs;\npub fn save() {\n    let _ = fs::write(\"x\", b\"\");\n}\n",
        ),
        (
            ".trellis/rules.toml",
            r#"version = 1
[layers.adapters]
order = 1
paths = ["src/adapters.rs", "src/lib.rs"]
[layers.ports]
order = 2
paths = ["src/ports.rs"]
[layers.core]
order = 3
paths = ["src/core.rs"]
[layers.model]
order = 4
paths = ["src/model.rs"]

[[access_rules]]
id = "core-does-no-io"
select = [
  { language = "rust", package = "std",   stdlib = true,  path = ["fs"] },
  { language = "rust", package = "std",   stdlib = true,  path = ["process"] },
  { language = "rust", package = "std",   stdlib = true,  path = ["net"] },
  { language = "rust", package = "tokio", stdlib = false, path = ["net", "TcpListener"] },
]
forbid_from = ["core", "ports", "model"]
"#,
        ),
    ]);
    let check = read(&store, "check", json!({"expectedBasis":pin}));
    assert_eq!(
        instances(&check, "core-does-no-io"),
        owned(&[
            ("src/adapters.rs", "std", "conforms"),
            ("src/core.rs", "std", "deviates"),
            ("src/model.rs", "tokio", "deviates"),
            ("src/ports.rs", "std", "deviates"),
        ]),
        "{check}"
    );
    // Each deviation's own sites, in their own spelling and at their lines.
    let spellings = |source: &str| -> Vec<(u64, String)> {
        let row = check["instances"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["rule"] == "core-does-no-io" && row["target"]["path"] == source)
            .unwrap();
        let mut sites: Vec<_> = row["evidence"]
            .as_array()
            .unwrap()
            .iter()
            .map(|site| {
                (
                    site["lines"]["start"].as_u64().unwrap(),
                    site["spelling"].as_str().unwrap().to_owned(),
                )
            })
            .collect();
        sites.sort();
        assert_eq!(row["referenceCount"].as_u64().unwrap(), sites.len() as u64);
        sites
    };
    let owned_sites = |sites: &[(u64, &str)]| -> Vec<(u64, String)> {
        sites
            .iter()
            .map(|(line, s)| (*line, (*s).to_owned()))
            .collect()
    };
    assert_eq!(
        spellings("src/core.rs"),
        owned_sites(&[
            (1, "fs"),
            (2, "std::process::Command as Cmd"),
            (4, "fs::read"),
            (5, "Cmd::new"),
        ])
    );
    assert_eq!(
        spellings("src/ports.rs"),
        owned_sites(&[
            (3, "s::net::TcpListener::bind"),
            (4, "::std::fs::read_to_string"),
        ])
    );
    assert_eq!(
        spellings("src/model.rs"),
        owned_sites(&[(3, "tokio::net::TcpListener::bind")])
    );
    // Explain reads the same instance.
    let explained = explain(&store, pin, &check, "core-does-no-io", "src/ports.rs");
    let rows = explained["instances"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{explained}");
    assert_eq!(rows[0]["status"], "deviates");
    assert_eq!(rows[0]["referenceCount"], 2);
}
