//! Literal dynamic imports, `import("x")` and unshadowed `require("x")`, resolve as a static
//! import of their specifier does (owner ruling 2026-11-20, #1264).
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

const MANIFEST: &str = r#"{"name":"web","dependencies":{"@tauri-apps/api":"^2.0.0","@tauri-apps/plugin-fs":"^2.0.0"}}"#;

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
fn read(store: &Store, kind: &str, pin: IndexPin) -> Value {
    let response = store.evidence_response().unwrap();
    let value = response
        .architecture_response(kind, &json!({"expectedBasis":pin}), &mut || Ok(()))
        .unwrap();
    response.finish(value).unwrap()
}
/// Where `source`'s site spelled `spelling` goes: `Ok` with the target file's path or
/// `npm:<package>`, or `Err` with its unresolved reason.
fn site(data: &Value, source: &str, spelling: &str) -> Result<String, String> {
    let unresolved: Vec<_> = data["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["source"]["path"] == source && row["site"]["spelling"] == spelling)
        .map(|row| row["reason"].as_str().unwrap().to_owned())
        .collect();
    let targets: Vec<_> = ["production", "tests"]
        .iter()
        .flat_map(|role| data[role].as_array().unwrap())
        .filter(|edge| {
            edge["source"]["path"] == source
                && edge["sites"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|site| site["spelling"] == spelling)
        })
        .map(|edge| match edge["target"]["kind"].as_str() {
            Some("externalPackage") => format!(
                "{}:{}",
                if edge["target"]["standardLibrary"] == true {
                    "node"
                } else {
                    "npm"
                },
                edge["target"]["package"].as_str().unwrap()
            ),
            _ => edge["target"]["path"].as_str().unwrap().to_owned(),
        })
        .collect();
    match (&unresolved[..], &targets[..]) {
        ([], [target]) => Ok(target.clone()),
        ([reason], []) => Err(reason.clone()),
        other => panic!("{source} {spelling}: {other:?}\n{data}"),
    }
}

/// Acceptance 1–3: literal specifiers resolve natively or to the nearest manifest's package,
/// in TypeScript and JavaScript; a declared `require` and non-literal arguments do not.
#[test]
fn literal_dynamic_imports_resolve_in_typescript_and_javascript() {
    let (_state, _root, store, pin) = fixture(&[
        ("web/package.json", MANIFEST),
        ("web/src/panel.ts", "export const panel = 1;\n"),
        ("web/src/panel.js", "export const panel = 1;\n"),
        (
            "web/src/events.ts",
            "export async function listen(name: string) {\n  await import(\"@tauri-apps/api/event\");\n  await import(`./panel`);\n  await import(`./${name}`);\n  await import(name);\n  return require(\"./panel\");\n}\n",
        ),
        (
            "web/src/events.js",
            "export async function listen(name) {\n  await import(\"@tauri-apps/api/event\");\n  await import(`./panel`);\n  await import(`./${name}`);\n  await import(name);\n}\n",
        ),
        (
            "web/src/fs.js",
            "const fs = require(\"@tauri-apps/plugin-fs\");\nconst panel = require('./panel.js');\nmodule.exports = { fs, panel };\n",
        ),
        (
            "web/src/shadow.js",
            "function require() {}\nrequire(\"@tauri-apps/plugin-fs\");\nimport(\"./panel.js\");\n",
        ),
        (
            "web/src/classy.js",
            "const C = class require {\n  static load() { return require(\"./panel\"); }\n};\nimport(\"./panel\");\n",
        ),
        (
            "web/src/classy.ts",
            "const C = class require {\n  static load() { return require(\"./panel\"); }\n};\nimport(\"./panel\");\n",
        ),
        (
            "web/src/qualified.ts",
            "namespace require.Inner {\n  export const n = 1;\n}\nrequire(\"./panel\");\nimport(\"./panel\");\n",
        ),
        (
            "web/src/ambient.ts",
            "declare module \"require\" {\n  export const n: 1;\n}\nnamespace Other.require {\n  export const n = 1;\n}\nrequire(\"./panel\");\nimport(\"./panel\");\n",
        ),
        (
            "web/src/nested.js",
            "export async function load() {\n  await import(await import('./panel.js'));\n  require(require('./panel.js'));\n}\n",
        ),
        (
            "web/src/nested.ts",
            "export async function load() {\n  await import(await import('./panel'));\n  require(require('./panel'));\n}\n",
        ),
        (
            "web/src/shadow.ts",
            "declare function require(id: string): unknown;\nrequire(\"@tauri-apps/plugin-fs\");\nrequire(\"./panel\");\n",
        ),
    ]);
    let data = read(&store, "references", pin);
    for source in ["web/src/events.ts", "web/src/events.js"] {
        let own = if source.ends_with(".ts") {
            "web/src/panel.ts"
        } else {
            "web/src/panel.js"
        };
        assert_eq!(
            site(&data, source, "import(\"@tauri-apps/api/event\")"),
            Ok("npm:@tauri-apps/api".into()),
            "{source}"
        );
        assert_eq!(
            site(&data, source, "import(`./panel`)"),
            Ok(own.into()),
            "{source}"
        );
        for spelling in ["import(`./${name}`)", "import(name)"] {
            assert_eq!(
                site(&data, source, spelling),
                Err("dynamic_import_unsupported".into()),
                "{source} {spelling}"
            );
        }
    }
    // An unshadowed `require` in TypeScript resolves too.
    assert_eq!(
        site(&data, "web/src/events.ts", "require(\"./panel\")"),
        Ok("web/src/panel.ts".into())
    );
    assert_eq!(
        site(&data, "web/src/fs.js", "require(\"@tauri-apps/plugin-fs\")"),
        Ok("npm:@tauri-apps/plugin-fs".into())
    );
    assert_eq!(
        site(&data, "web/src/fs.js", "require('./panel.js')"),
        Ok("web/src/panel.js".into())
    );
    // A file that declares `require` keeps every `require` call unknown; `import()` is syntax.
    for (source, spellings) in [
        (
            "web/src/shadow.js",
            &["require(\"@tauri-apps/plugin-fs\")"][..],
        ),
        (
            "web/src/shadow.ts",
            &["require(\"@tauri-apps/plugin-fs\")", "require(\"./panel\")"][..],
        ),
    ] {
        for spelling in spellings {
            assert_eq!(
                site(&data, source, spelling),
                Err("javascript_require_declared".into()),
                "{source} {spelling}"
            );
        }
    }
    assert_eq!(
        site(&data, "web/src/shadow.js", "import(\"./panel.js\")"),
        Ok("web/src/panel.js".into())
    );
    // A named class expression declares `require` inside its class (#1450 review).
    for (source, own) in [
        ("web/src/classy.js", "web/src/panel.js"),
        ("web/src/classy.ts", "web/src/panel.ts"),
    ] {
        assert_eq!(
            site(&data, source, "require(\"./panel\")"),
            Err("javascript_require_declared".into()),
            "{source}"
        );
        assert_eq!(
            site(&data, source, "import(\"./panel\")"),
            Ok(own.into()),
            "{source}"
        );
    }
    // A qualified namespace binds its leftmost name; a quoted ambient module name and a
    // namespace's inner name bind nothing (#1450 review).
    assert_eq!(
        site(&data, "web/src/qualified.ts", "require(\"./panel\")"),
        Err("javascript_require_declared".into())
    );
    for source in ["web/src/qualified.ts", "web/src/ambient.ts"] {
        assert_eq!(
            site(&data, source, "import(\"./panel\")"),
            Ok("web/src/panel.ts".into()),
            "{source}"
        );
    }
    assert_eq!(
        site(&data, "web/src/ambient.ts", "require(\"./panel\")"),
        Ok("web/src/panel.ts".into())
    );
    // A literal import inside another call's argument is a site of its own; the outer call,
    // whose argument is no literal, stays unknown.
    for (source, own, specifier) in [
        ("web/src/nested.js", "web/src/panel.js", "./panel.js"),
        ("web/src/nested.ts", "web/src/panel.ts", "./panel"),
    ] {
        for (outer, inner) in [
            (
                format!("import(await import('{specifier}'))"),
                format!("import('{specifier}')"),
            ),
            (
                format!("require(require('{specifier}'))"),
                format!("require('{specifier}')"),
            ),
        ] {
            assert_eq!(
                site(&data, source, &outer),
                Err("dynamic_import_unsupported".into()),
                "{source} {outer}"
            );
            assert_eq!(
                site(&data, source, &inner),
                Ok(own.into()),
                "{source} {inner}"
            );
        }
    }
}

const RULES: &str = r#"version = 1
[layers.core]
order = 1
paths = ["core/**"]
[layers.ui]
order = 2
paths = ["ui/**"]
"#;

/// The `$layers` instance of `ui/view.js` importing `core/model.js`, without its evidence
/// and fixture-specific IDs.
fn layer_instance(view: &str) -> Value {
    let (_state, _root, store, pin) = fixture(&[
        (".trellis/rules.toml", RULES),
        ("core/model.js", "export const model = 1;\n"),
        ("ui/view.js", view),
    ]);
    let checked = read(&store, "check", pin);
    let instances: Vec<_> = checked["instances"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["rule"] == "$layers")
        .cloned()
        .collect();
    let [instance] = &instances[..] else {
        panic!("one $layers instance: {checked}");
    };
    // Each fixture has its own root, so its source set and syntax IDs are its own.
    let mut instance = instance.clone();
    instance.as_object_mut().unwrap().remove("evidence");
    for end in ["target", "destination"] {
        let end = instance[end].as_object_mut().unwrap();
        end.remove("sid");
        end.remove("sourceSetId");
    }
    instance
}

/// Acceptance 4: a relative `import("./x")` is the same `$layers` instance as `import "./x"`.
#[test]
fn a_relative_dynamic_import_is_the_static_imports_layers_instance() {
    let dynamic = layer_instance(
        "export async function load() {\n  await import(\"../core/model.js\");\n}\n",
    );
    let statically = layer_instance("import \"../core/model.js\";\n");
    assert_eq!(dynamic["target"]["path"], "ui/view.js", "{dynamic}");
    assert_eq!(dynamic["destination"]["path"], "core/model.js", "{dynamic}");
    assert_eq!(dynamic, statically);
}
