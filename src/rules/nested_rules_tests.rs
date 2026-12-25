//! #1569, slice 4: a nested app's own `.trellis/rules.toml`. One test per required behaviour
//! of the design note's slice 4: layers and policy, relative patterns, unassigned files, apps,
//! `may_use`, reported-name collisions, exceptions, absorption, identity, proposals, bounds,
//! the keys a later slice reads, and `rules for`.
use super::access_tests::row;
use super::bundle::{NESTED_FILE_LIMIT, nested_rules_path};
use super::nested_app_tests::{package, snapshot};
use super::*;
use crate::references::Snapshot;

const NESTED: &str = "inner/.trellis/rules.toml";

/// One root layer over every path.
const ALL: &str = "version = 1\n[layers.all]\norder = 1\npaths = [\"**\"]\n";

/// Two ordered layers of the nested workspace `inner`, by its own paths.
const TWO: &str = "version = 1\n[layers.api]\norder = 1\npaths = [\"src/lib.rs\"]\n[layers.core]\norder = 2\npaths = [\"src/a.rs\", \"src/b.rs\"]\n";

/// The bundle of the root file `root` with the nested files `nested` (path, text), its
/// nested apps decided against `snapshot`'s manifests.
fn bundle(root: &str, nested: &[(&str, &str)], snapshot: &Snapshot) -> Result<Config> {
    let mut texts: BTreeMap<String, String> = nested
        .iter()
        .map(|(path, text)| ((*path).to_owned(), (*text).to_owned()))
        .collect();
    with_nested(
        parse(root)?,
        &snapshot.manifests,
        &mut texts,
        &mut || Ok(()),
    )
}

/// The check of `config` over `snapshot`, and each file's layer.
fn evaluated(
    config: &Config,
    snapshot: &Snapshot,
) -> Result<(Value, BTreeMap<String, Option<String>>)> {
    let refs = project_for_rules(&[config], snapshot, &[], None, None, &[], 5, &mut || Ok(()))?;
    let evaluation = evaluate_with_layers(config, snapshot, &refs, &[], &mut || Ok(()))?;
    let layers = evaluation
        .layers
        .iter()
        .map(|(path, layer)| ((*path).to_owned(), layer.map(str::to_owned)))
        .collect();
    Ok((evaluation.data, layers))
}

/// The check of the bundle of `root` and `nested` over `snapshot`.
fn checked(
    root: &str,
    nested: &[(&str, &str)],
    snapshot: &Snapshot,
) -> (Value, BTreeMap<String, Option<String>>) {
    evaluated(&bundle(root, nested, snapshot).unwrap(), snapshot).unwrap()
}

/// The located diagnostic that reading or checking the bundle fails with.
fn failure(root: &str, nested: &[(&str, &str)], snapshot: &Snapshot) -> Value {
    let error = match bundle(root, nested, snapshot) {
        Err(error) => error,
        Ok(config) => evaluated(&config, snapshot).expect_err("the check fails"),
    };
    diagnostic(&error).unwrap_or_else(|| panic!("not located: {error:#}"))
}

fn layer<'a>(layers: &'a BTreeMap<String, Option<String>>, path: &str) -> Option<&'a str> {
    layers
        .get(path)
        .unwrap_or_else(|| panic!("{path}: {layers:?}"))
        .as_deref()
}

/// The check's apps by name, with their production counts.
fn app_counts(data: &Value) -> Vec<(String, Value)> {
    data["apps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|app| {
            (
                app["name"].as_str().unwrap().to_owned(),
                app["counts"].clone(),
            )
        })
        .collect()
}

/// An outer package and a nested workspace `inner` whose crate root `src/lib.rs` calls down
/// into `src/a.rs` and is called back from `src/b.rs`, with a loose file `tool/gen.rs`.
fn layered() -> Snapshot {
    let outer = package("outer", "");
    let inner = package("inner", "[workspace]\n");
    snapshot(&[
        ("Cargo.toml", &outer),
        ("src/main.rs", "fn main() {}\n"),
        ("src/lib.rs", "pub fn shared() {}\n"),
        ("inner/Cargo.toml", &inner),
        (
            "inner/src/lib.rs",
            "pub mod a;\npub mod b;\npub fn run() {\n    a::go();\n}\n",
        ),
        ("inner/src/a.rs", "pub fn go() {}\n"),
        ("inner/src/b.rs", "pub fn back() {\n    crate::run();\n}\n"),
        ("inner/tool/gen.rs", "pub fn generate() {}\n"),
    ])
}

/// A nested file's layers assign the nested files, are reported as `<root>:<name>`, and are
/// judged by its own order: a downward pair conforms, an upward one deviates and fails the
/// check, counted under the nested app.
#[test]
fn nested_layers_judge_pairs_by_their_own_order() {
    let shot = layered();
    let (data, layers) = checked(ALL, &[(NESTED, TWO)], &shot);
    assert_eq!(layer(&layers, "inner/src/lib.rs"), Some("inner:api"));
    assert_eq!(layer(&layers, "inner/src/a.rs"), Some("inner:core"));
    assert_eq!(layer(&layers, "src/lib.rs"), Some("all"));
    let down = row(&data, "$layers", "inner/src/lib.rs", "inner/src/a.rs");
    assert_eq!(
        (
            &down["status"],
            &down["sourceLayer"],
            &down["destinationLayer"]
        ),
        (
            &json!("conforms"),
            &json!("inner:api"),
            &json!("inner:core")
        )
    );
    let up = row(&data, "$layers", "inner/src/b.rs", "inner/src/lib.rs");
    assert_eq!(up["status"], "deviates");
    assert_eq!(data["counts"]["deviates"], 1);
    let inner = app_counts(&data)
        .into_iter()
        .find(|(name, _)| name == "inner")
        .unwrap();
    assert_eq!(inner.1["deviates"], 1, "{data}");
    // Without the nested file the same pairs are inside one implicit layer.
    let (data, layers) = checked(ALL, &[], &shot);
    assert_eq!(layer(&layers, "inner/src/a.rs"), Some("inner"));
    assert_eq!(data["counts"]["deviates"], 0);
}

/// A nested file's patterns are read from its root, and one that tries to leave it is a
/// located error in the nested file.
#[test]
fn nested_patterns_are_relative_to_the_nested_root() {
    let shot = layered();
    let code = "version = 1\n[layers.code]\norder = 1\npaths = [\"src/**\"]\n";
    let (_, layers) = checked(ALL, &[(NESTED, code)], &shot);
    assert_eq!(layer(&layers, "inner/src/a.rs"), Some("inner:code"));
    // The root file's `**` assigns nothing in the nested scope, and the nested file's
    // `src/**` does not reach `tool/`.
    assert_eq!(layer(&layers, "inner/tool/gen.rs"), None);
    for bad in ["../src/**", "/src/**"] {
        let text = format!("version = 1\n[layers.code]\norder = 1\npaths = [\"{bad}\"]\n");
        let d = failure(ALL, &[(NESTED, &text)], &shot);
        assert_eq!(
            (d["path"].as_str(), d["kind"].as_str(), d["line"].as_u64()),
            (Some(NESTED), Some("glob"), Some(4)),
            "{bad}"
        );
    }
}

/// With a nested file, a nested file that no nested layer selects is unassigned. The nested
/// file's `unassigned = "forbid"` makes each such production file a `$unassigned`
/// instance; the root file's does not reach the nested scope.
#[test]
fn a_nested_file_decides_its_own_unassigned_files() {
    let shot = layered();
    let api = "[layers.api]\norder = 1\npaths = [\"src/lib.rs\"]\n";
    let forbid = "[layer_policy]\nunassigned = \"forbid\"\n";
    let unassigned = |data: &Value| -> Vec<String> {
        super::access_tests::rows(data, "instances", "$unassigned")
            .into_iter()
            .map(|(path, _, _)| path)
            .collect()
    };
    let nested = format!("version = 1\n{forbid}{api}");
    let (data, layers) = checked(ALL, &[(NESTED, &nested)], &shot);
    assert_eq!(layer(&layers, "inner/src/a.rs"), None);
    assert_eq!(
        unassigned(&data),
        ["inner/src/a.rs", "inner/src/b.rs", "inner/tool/gen.rs"]
    );
    assert_eq!(data["unassignedFileCount"], 3);
    let root = format!("version = 1\n{forbid}[layers.all]\norder = 1\npaths = [\"**\"]\n");
    let nested = format!("version = 1\n{api}");
    let (data, _) = checked(&root, &[(NESTED, &nested)], &shot);
    assert!(unassigned(&data).is_empty(), "{data}");
    assert_eq!(data["unassignedFileCount"], 3);
}

/// The apps of the prepared inventory, and the app each path is in.
fn assigned(config: &Config, snapshot: &Snapshot, paths: &[&str]) -> (Vec<String>, Vec<Value>) {
    let base = prepare(config, snapshot, &mut || Ok(())).unwrap();
    let apps = base.apps().to_vec();
    let names = apps.iter().map(|app| app.name.clone()).collect();
    let assignment = AppAssignment::for_paths(config, apps.clone(), paths, &mut || Ok(())).unwrap();
    let of = paths
        .iter()
        .map(|path| json!(assignment.file(path).map(|at| apps[at].name.clone())))
        .collect();
    (names, of)
}

/// Answer 2: a nested file's `[apps]` replace the detected nested app. One table with a
/// narrower root is the scope's only app, and a file outside its root is in no app; two
/// tables are two apps, each with its own layers.
#[test]
fn nested_apps_replace_the_detected_app() {
    let shot = layered();
    let one = "version = 1\n[apps.core]\nroots = [\"src\"]\n[layers.code]\norder = 1\npaths = [\"src/**\"]\n";
    let config = bundle(ALL, &[(NESTED, one)], &shot).unwrap();
    let (apps, of) = assigned(&config, &shot, &["inner/src/a.rs", "inner/tool/gen.rs"]);
    assert_eq!(apps, ["outer", "inner:core"]);
    assert_eq!(of, [json!("inner:core"), Value::Null]);
    let two = "version = 1\n[apps.core]\nroots = [\"src\"]\n[apps.tool]\nroots = [\"tool\"]\n[layers.code]\napp = \"core\"\norder = 1\npaths = [\"src/**\"]\n[layers.gen]\napp = \"tool\"\norder = 1\npaths = [\"tool/**\"]\n";
    let config = bundle(ALL, &[(NESTED, two)], &shot).unwrap();
    let (apps, of) = assigned(&config, &shot, &["inner/src/a.rs", "inner/tool/gen.rs"]);
    assert_eq!(apps, ["outer", "inner:core", "inner:tool"]);
    assert_eq!(of, [json!("inner:core"), json!("inner:tool")]);
    let (data, layers) = evaluated(&config, &shot).unwrap();
    assert_eq!(layer(&layers, "inner/tool/gen.rs"), Some("inner:gen"));
    // An ordered layer of two apps' scope must name its app, in the nested file.
    let unnamed = "version = 1\n[apps.core]\nroots = [\"src\"]\n[apps.tool]\nroots = [\"tool\"]\n[layers.code]\norder = 1\npaths = [\"src/**\"]\n";
    let d = failure(ALL, &[(NESTED, unnamed)], &shot);
    assert_eq!(
        (d["path"].as_str(), d["kind"].as_str()),
        (Some(NESTED), Some("schema"))
    );
    assert!(data["apps"].as_array().unwrap().len() == 3);
}

/// An outer package with a nested workspace `inner` that holds a nested workspace `deep`.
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
        ("inner/deep/src/lib.rs", "pub fn dig() {}\n"),
    ])
}

/// A nested file's app authored at `.` absorbs a nested workspace below it: that workspace
/// is no app, its files are the nested file's, and its own rules file is not read, which the
/// check says. Without the table, the inner workspace is its own app with its own file.
#[test]
fn a_nested_file_absorbs_a_workspace_below_it() {
    let shot = nested_in_nested();
    let absorbing =
        "version = 1\n[apps.all]\nroots = [\".\"]\n[layers.code]\norder = 1\npaths = [\"**\"]\n";
    // Never read, so never parsed.
    let deep = ("inner/deep/.trellis/rules.toml", "not toml [");
    let config = bundle(ALL, &[(NESTED, absorbing), deep], &shot).unwrap();
    assert!(config.nested_file("inner/deep").is_none());
    let (data, layers) = evaluated(&config, &shot).unwrap();
    assert_eq!(layer(&layers, "inner/deep/src/lib.rs"), Some("inner:code"));
    let names: Vec<String> = app_counts(&data)
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert_eq!(names, ["outer", "inner:all"]);
    let limitations = data["limitations"].to_string();
    assert!(
        limitations.contains("1 nested rules file was not read"),
        "{limitations}"
    );
    let codes = data["limitations"].as_array().unwrap().iter();
    let codes: Vec<_> = codes
        .flat_map(|text| limitation_codes(text.as_str().unwrap()).unwrap())
        .collect();
    assert_eq!(codes, [("unreadRulesFiles", 1)], "{limitations}");
    // A nested file with no app at or above `deep` leaves it its own app, and reads its file.
    let deep_rules = "version = 1\n[layers.dig]\norder = 1\npaths = [\"src/**\"]\n";
    let config = bundle(
        ALL,
        &[
            (NESTED, TWO),
            ("inner/deep/.trellis/rules.toml", deep_rules),
        ],
        &shot,
    )
    .unwrap();
    let (data, layers) = evaluated(&config, &shot).unwrap();
    assert_eq!(
        layer(&layers, "inner/deep/src/lib.rs"),
        Some("inner/deep:dig")
    );
    let names: Vec<String> = app_counts(&data)
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert_eq!(names, ["outer", "inner", "deep"]);
}

/// A root package `trellis` whose library has a shared crate root and an `engine` module,
/// and a nested workspace `inner` that depends on it and calls both.
fn uses() -> Snapshot {
    let outer = package("trellis", "");
    let inner = package(
        "inner",
        "[workspace]\n[dependencies]\ntrellis = { path = \"..\" }\n",
    );
    snapshot(&[
        ("Cargo.toml", &outer),
        ("src/main.rs", "fn main() {}\n"),
        ("src/lib.rs", "pub mod engine;\npub fn shared() {}\n"),
        ("src/engine.rs", "pub fn work() {}\n"),
        ("inner/Cargo.toml", &inner),
        (
            "inner/src/lib.rs",
            "pub fn run() {\n    trellis::shared();\n    trellis::engine::work();\n}\n",
        ),
        ("inner/tool/gen.rs", "pub fn generate() {}\n"),
    ])
}

const ROOT_SHARED: &str = "version = 1\n[layers.shared]\nshared = true\npaths = [\"src/lib.rs\"]\n[layers.engine]\norder = 1\npaths = [\"src/engine.rs\"]\n";

/// The nested driver may use the root app's `shared`, which its own file also names.
const DRIVER: &str = "version = 1\n[apps.driver]\nroots = [\".\"]\nmay_use = { trellis = [\"shared\"] }\n[layers.shared]\norder = 1\npaths = [\"src/**\"]\n";

/// Decision 17: a nested app's `may_use` names the root app by its reported name, and its
/// layers among that app's own: the root's `shared`, not the nested file's. A resolved pair
/// into it conforms; one into another root layer deviates.
#[test]
fn a_nested_may_use_names_the_used_apps_own_layers() {
    let shot = uses();
    let (data, layers) = checked(ROOT_SHARED, &[(NESTED, DRIVER)], &shot);
    assert_eq!(layer(&layers, "inner/src/lib.rs"), Some("inner:shared"));
    let shared = row(&data, "$layers", "inner/src/lib.rs", "src/lib.rs");
    assert_eq!(
        (&shared["status"], &shared["destinationLayer"]),
        (&json!("conforms"), &json!("shared"))
    );
    let engine = row(&data, "$layers", "inner/src/lib.rs", "src/engine.rs");
    assert_eq!(engine["status"], "deviates");
    // Without the declaration both are between two apps.
    let silent = "version = 1\n[apps.driver]\nroots = [\".\"]\n[layers.shared]\norder = 1\npaths = [\"src/**\"]\n";
    let (data, _) = checked(ROOT_SHARED, &[(NESTED, silent)], &shot);
    let shared = row(&data, "$layers", "inner/src/lib.rs", "src/lib.rs");
    assert_eq!(shared["unresolved"], json!(["cross_app"]));
}

/// A key that names a local app and another file's app is `ambiguity` in the nested file.
#[test]
fn a_may_use_key_that_names_two_apps_is_ambiguous() {
    let shot = uses();
    let two = "version = 1\n[apps.trellis]\nroots = [\"src\"]\n[apps.driver]\nroots = [\"tool\"]\nmay_use = { trellis = [\"shared\"] }\n[layers.code]\napp = \"trellis\"\norder = 1\npaths = [\"src/**\"]\n";
    let d = failure(ROOT_SHARED, &[(NESTED, two)], &shot);
    assert_eq!(
        (d["path"].as_str(), d["kind"].as_str(), d["line"].as_u64()),
        (Some(NESTED), Some("ambiguity"), Some(6))
    );
}

/// The root package depends on the nested workspace and calls its crate root and a module.
fn used() -> Snapshot {
    let outer = package("trellis", "[dependencies]\ninner = { path = \"inner\" }\n");
    let inner = package("inner", "[workspace]\n");
    snapshot(&[
        ("Cargo.toml", &outer),
        ("src/main.rs", "fn main() {}\n"),
        (
            "src/lib.rs",
            "pub fn go() {\n    inner::run();\n    inner::deep::dig();\n}\n",
        ),
        ("inner/Cargo.toml", &inner),
        ("inner/src/lib.rs", "pub mod deep;\npub fn run() {}\n"),
        ("inner/src/deep.rs", "pub fn dig() {}\n"),
    ])
}

const DRIVEN: &str = "version = 1\n[apps.driver]\nroots = [\".\"]\n[layers.api]\norder = 1\npaths = [\"src/lib.rs\"]\n[layers.deep]\norder = 2\npaths = [\"src/deep.rs\"]\n";

/// A root app authored at a root that does not cover the nested workspace declares
/// `may_use` of the nested app by its reported name and one of its layers. Authored at `.`,
/// it absorbs the workspace: its file is not read, and its app is no app to name.
#[test]
fn a_root_may_use_names_a_nested_app_and_its_layer() {
    let shot = used();
    let root = "version = 1\n[apps.core]\nroots = [\"src\"]\nmay_use = { \"inner:driver\" = [\"api\"] }\n[layers.all]\napp = \"core\"\norder = 1\npaths = [\"src/**\"]\n";
    let (data, _) = checked(root, &[(NESTED, DRIVEN)], &shot);
    let api = row(&data, "$layers", "src/lib.rs", "inner/src/lib.rs");
    assert_eq!(
        (&api["status"], &api["destinationLayer"]),
        (&json!("conforms"), &json!("inner:api"))
    );
    let deep = row(&data, "$layers", "src/lib.rs", "inner/src/deep.rs");
    assert_eq!(deep["status"], "deviates");
    let covering = root.replace("roots = [\"src\"]", "roots = [\".\"]");
    let config = bundle(&covering, &[(NESTED, DRIVEN)], &shot).unwrap();
    assert!(config.nested_file("inner").is_none());
    let d = failure(&covering, &[(NESTED, DRIVEN)], &shot);
    assert_eq!(
        (d["path"].as_str(), d["kind"].as_str(), d["line"].as_u64()),
        (Some(RULES_PATH), Some("reference"), Some(4))
    );
}

/// Decision 18: a reported name another declaration has is a located `ambiguity` error at
/// the declaration read later, here the nested one.
#[test]
fn a_reported_name_collision_is_ambiguous() {
    let shot = layered();
    let root = format!("{ALL}[layers.\"inner:api\"]\norder = 2\npaths = [\"src/lib.rs\"]\n");
    let d = failure(&root, &[(NESTED, TWO)], &shot);
    assert_eq!(
        (d["path"].as_str(), d["kind"].as_str(), d["line"].as_u64()),
        (Some(NESTED), Some("ambiguity"), Some(2))
    );
}

/// A `$layers` exception of `source` -> `destination`.
fn exception(source: &str, destination: &str) -> String {
    format!(
        "[[exceptions]]\nrule = \"$layers\"\ntarget = {{ language = \"rust\", path = \"{source}\" }}\ndestination = {{ language = \"rust\", path = \"{destination}\" }}\nreason = \"reviewed\"\n"
    )
}

/// Decision 19: a pair inside a nested app is excepted in its file, by paths relative to its
/// root; the root file cannot hold it. A pair that leaves the nested root is excepted in the
/// root file, and the nested file cannot name its other end.
#[test]
fn exceptions_live_in_the_file_that_owns_the_pair() {
    let shot = layered();
    let nested = format!("{TWO}{}", exception("src/b.rs", "src/lib.rs"));
    let (data, _) = checked(ALL, &[(NESTED, &nested)], &shot);
    let up = row(&data, "$layers", "inner/src/b.rs", "inner/src/lib.rs");
    assert_eq!(
        (&up["status"], &up["excepted"]),
        (&json!("deviates"), &json!(true))
    );
    assert_eq!(data["counts"]["deviates"], 0);
    let root = format!("{ALL}{}", exception("inner/src/b.rs", "inner/src/lib.rs"));
    let d = failure(&root, &[(NESTED, TWO)], &shot);
    assert_eq!(
        (d["path"].as_str(), d["kind"].as_str()),
        (Some(RULES_PATH), Some("reference"))
    );
    assert!(d["message"].as_str().unwrap().contains(NESTED), "{d}");

    let shot = uses();
    let root = format!(
        "{ROOT_SHARED}{}",
        exception("inner/src/lib.rs", "src/engine.rs")
    );
    let (data, _) = checked(&root, &[(NESTED, DRIVER)], &shot);
    let engine = row(&data, "$layers", "inner/src/lib.rs", "src/engine.rs");
    assert_eq!(
        (&engine["status"], &engine["excepted"]),
        (&json!("deviates"), &json!(true))
    );
    let nested = format!("{DRIVER}{}", exception("src/lib.rs", "../src/engine.rs"));
    let d = failure(ROOT_SHARED, &[(NESTED, &nested)], &shot);
    assert_eq!(
        (d["path"].as_str(), d["kind"].as_str()),
        (Some(NESTED), Some("reference"))
    );
}

/// A key a later slice reads is a located error in the nested file that names that slice,
/// never ignored.
#[test]
fn a_key_a_later_slice_reads_is_refused() {
    let shot = layered();
    for (key, line) in [
        (
            "[[access_rules]]\nid = \"guard\"\nselect = [{ layer = \"api\" }]\nallow_only_from = [\"src/**\"]\n",
            8,
        ),
        ("test_features = [\"fixtures\"]\n", 1),
        ("[roles.handlers]\nselect = { paths = [\"src/**\"] }\n", 8),
    ] {
        // A top-level key goes before the tables.
        let text = if key.starts_with('[') {
            format!("{TWO}{key}")
        } else {
            format!("{key}{TWO}")
        };
        let d = failure(ALL, &[(NESTED, &text)], &shot);
        assert_eq!(
            (d["path"].as_str(), d["kind"].as_str(), d["line"].as_u64()),
            (Some(NESTED), Some("schema"), Some(line)),
            "{key}"
        );
        assert!(d["message"].as_str().unwrap().contains("slice 5"), "{d}");
    }
}

/// The bundle's one `contentHash` covers every file read: without a nested app it is the
/// root file's alone; editing, adding or removing only a nested file changes it.
#[test]
fn the_content_hash_covers_every_nested_file() {
    let plain = bundle(ALL, &[], &snapshot(&[("src/lib.rs", "pub fn a() {}\n")])).unwrap();
    assert_eq!(plain.content_hash, parse(ALL).unwrap().content_hash);
    let shot = layered();
    let implicit = bundle(ALL, &[], &shot).unwrap().content_hash;
    let two = bundle(ALL, &[(NESTED, TWO)], &shot).unwrap().content_hash;
    let edited = TWO.replace("order = 2", "order = 3");
    let edited = bundle(ALL, &[(NESTED, &edited)], &shot)
        .unwrap()
        .content_hash;
    let hashes: BTreeSet<&str> = [
        plain.content_hash.as_str(),
        implicit.as_str(),
        two.as_str(),
        edited.as_str(),
    ]
    .into();
    assert_eq!(hashes.len(), 4);
    assert_eq!(
        descriptor(&bundle(ALL, &[(NESTED, TWO)], &shot).unwrap())["contentHash"],
        two
    );
}

/// Bounds: more than 64 nested files is `too_large` at the root file, and the files' bytes
/// together are bounded by the configuration bound, at the nested file that passes it. The
/// first error wins: the root file's, then the nested files' in root order.
#[test]
fn nested_files_are_bounded_and_the_first_error_wins() {
    let mut files: Vec<(String, String)> = vec![("Cargo.toml".into(), package("outer", ""))];
    let mut nested = Vec::new();
    for at in 0..=NESTED_FILE_LIMIT {
        let dir = format!("w{at:02}");
        files.push((format!("{dir}/Cargo.toml"), package(&dir, "[workspace]\n")));
        files.push((format!("{dir}/src/lib.rs"), "pub fn f() {}\n".into()));
        nested.push((nested_rules_path(&dir), "version = 1\n".to_owned()));
    }
    let borrowed: Vec<(&str, &str)> = files
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    let shot = snapshot(&borrowed);
    let texts: Vec<(&str, &str)> = nested
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    let d = diagnostic(&bundle(ALL, &texts, &shot).err().unwrap()).unwrap();
    assert_eq!(
        (d["path"].as_str(), d["kind"].as_str()),
        (Some(RULES_PATH), Some("too_large"))
    );
    assert!(bundle(ALL, &texts[..NESTED_FILE_LIMIT], &shot).is_ok());

    let shot = layered();
    let big = format!("version = 1\n# {}\n", "x".repeat(CONFIG_BYTES));
    let d = failure(ALL, &[(NESTED, &big)], &shot);
    assert_eq!(
        (d["path"].as_str(), d["kind"].as_str()),
        (Some(NESTED), Some("too_large"))
    );
    // Errors in two nested files: the first in root order wins; with one in the root file
    // too, the root file's.
    let shot = nested_in_nested();
    let broken = [
        (NESTED, "version = 2\n"),
        ("inner/deep/.trellis/rules.toml", "["),
    ];
    assert_eq!(failure(ALL, &broken, &shot)["path"], NESTED);
    assert_eq!(failure("version = 2\n", &broken, &shot)["path"], RULES_PATH);
}

/// A proposal that touches a nested app's rules file, alone or with a source hunk, is
/// `proposal_unsupported`. One that changes the root file keeps the nested files.
#[test]
fn a_patch_of_a_nested_rules_file_is_refused() {
    let shot = layered();
    let live = bundle(ALL, &[(NESTED, TWO)], &shot).unwrap();
    let nested = "diff --git a/inner/.trellis/rules.toml b/inner/.trellis/rules.toml\n--- a/inner/.trellis/rules.toml\n+++ b/inner/.trellis/rules.toml\n@@ -1 +1 @@\n-version = 1\n+version = 1 \n";
    let source = "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1 +1,2 @@\n pub fn shared() {}\n+pub fn more() {}\n";
    for text in [nested.to_owned(), format!("{source}{nested}")] {
        let patch = parse_patch(&text, CLI_PATCH_BYTES).unwrap();
        let error = proposed_rules(&patch, &live).err().unwrap().to_string();
        assert!(
            error.starts_with("invalid_request: proposal_unsupported"),
            "{error}"
        );
    }
    // A nested app with no file yet: adding one is refused too.
    let implicit = bundle(ALL, &[], &shot).unwrap();
    let added = "diff --git a/inner/.trellis/rules.toml b/inner/.trellis/rules.toml\nnew file mode 100644\n--- /dev/null\n+++ b/inner/.trellis/rules.toml\n@@ -0,0 +1 @@\n+version = 1\n";
    let patch = parse_patch(added, CLI_PATCH_BYTES).unwrap();
    assert!(proposed_rules(&patch, &implicit).is_err());
    let root = "diff --git a/.trellis/rules.toml b/.trellis/rules.toml\n--- a/.trellis/rules.toml\n+++ b/.trellis/rules.toml\n@@ -1,4 +1,4 @@\n version = 1\n [layers.all]\n-order = 1\n+order = 2\n paths = [\"**\"]\n";
    let patch = parse_patch(root, CLI_PATCH_BYTES).unwrap();
    let proposed = proposed_rules(&patch, &live).unwrap().unwrap();
    assert!(proposed.nested_file("inner").is_some());
    assert_ne!(proposed.content_hash, live.content_hash);
}

/// `rules for` answers a nested path from its own file: its reported layer, every reachable
/// layer, and its `scope`; a root path's `scope` is null, and a nested app with no file has
/// a scope with no rules file.
#[test]
fn rules_for_reads_a_nested_file() {
    let shot = layered();
    let config = bundle(ALL, &[(NESTED, TWO)], &shot).unwrap();
    let facts = |path: &str| PathFacts {
        path: path.into(),
        stored: None,
    };
    let answer = rules_for(
        &config,
        &[facts("inner/src/b.rs"), facts("src/lib.rs")],
        &shot.manifests,
        &mut || Ok(()),
    )
    .unwrap();
    assert_eq!(answer["rulesForVersion"], "rules-for:v2");
    let nested = &answer["paths"][0];
    assert_eq!(nested["layer"]["name"], "inner:core");
    assert_eq!(nested["layer"]["app"], Value::Null);
    assert_eq!(
        nested["scope"],
        json!({"root":"inner","rulesFile":NESTED,
            "layerPolicy":{"peers":"forbid","sharedOutbound":"forbid","unassigned":"allow"},
            "denied":[]})
    );
    assert_eq!(
        nested["references"],
        json!([{"status":"conforms","key":"same_layer","layers":["inner:core"]},
            {"status":"deviates","key":"order","layers":["inner:api"]},
            {"status":"unknown","key":"cross_app","layers":["all"]}])
    );
    assert_eq!(answer["paths"][1]["scope"], Value::Null);
    let implicit = bundle(ALL, &[], &shot).unwrap();
    let answer = rules_for(
        &implicit,
        &[facts("inner/src/b.rs")],
        &shot.manifests,
        &mut || Ok(()),
    )
    .unwrap();
    assert_eq!(answer["paths"][0]["scope"]["rulesFile"], Value::Null);
    assert_eq!(answer["paths"][0]["layer"]["name"], "inner");
}

/// Rules edits write the root file only: assigning a file of a nested app's scope, or
/// excepting a pair inside a nested app with its own file, is refused, typed.
#[test]
fn a_rules_edit_into_a_nested_scope_is_refused() {
    let shot = layered();
    let base = bundle(ALL, &[(NESTED, TWO)], &shot).unwrap();
    let request = |operations: Value| -> crate::rules_edit::Request {
        serde_json::from_value(
            json!({"indexGeneration":"f64aac54-3da7-4a00-8c9b-4ec2efdeff32",
            "indexRevision":1,"baseHash":base.content_hash,"operations":operations}),
        )
        .unwrap()
    };
    let endpoint = |path: &str| json!({"language":"rust","path":path});
    for operations in [
        json!([{"type":"assignFile","path":"inner/tool/gen.rs","layer":"all"}]),
        json!([{"type":"addExceptions","reason":"r","pairs":[
            {"source":endpoint("inner/src/b.rs"),"destination":endpoint("inner/src/lib.rs")}]}]),
    ] {
        let error = crate::rules_edit::propose(&base, &request(operations), &mut || Ok(()))
            .err()
            .unwrap()
            .to_string();
        assert!(
            error.starts_with("invalid_request: rules_edit_nested_scope"),
            "{error}"
        );
    }
    // A pair that leaves the nested root is the root file's.
    let leaving = json!([{"type":"addExceptions","reason":"r","pairs":[
        {"source":endpoint("inner/src/b.rs"),"destination":endpoint("src/lib.rs")}]}]);
    let proposal = crate::rules_edit::propose(&base, &request(leaving), &mut || Ok(())).unwrap();
    assert!(proposal.config.nested_file("inner").is_some());
}

/// A nested source that edits the root rules file on disk while the nested file is read, as a
/// concurrent edit would, and gives an invalid nested file.
struct EditingSource {
    root: std::path::PathBuf,
}

impl super::bundle::NestedSource for EditingSource {
    fn read(&mut self, _path: &str) -> std::io::Result<Option<String>> {
        std::fs::write(
            self.root.join(RULES_PATH),
            "version = 1\n[layers.edited]\norder = 1\npaths = [\"**\"]\n",
        )?;
        Ok(Some("version = 2\n".into()))
    }

    fn exists(&mut self, _path: &str) -> bool {
        true
    }
}

/// The owner's rules come from one capture: when a nested file does not load, the lenient
/// root file is the bytes the strict attempt read, not a second read of the root file.
#[test]
fn the_owner_keeps_the_root_file_of_the_same_capture() {
    let shot = layered();
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(".trellis")).unwrap();
    std::fs::write(dir.path().join(RULES_PATH), ALL).unwrap();
    let manifests = shot.manifests.clone();
    let root = dir.path().to_owned();
    let (config, unreadable) = super::bundle::load_owner_from(
        dir.path(),
        || Ok(manifests),
        |_| Ok(Box::new(EditingSource { root })),
    );
    let config = config.unwrap();
    assert!(unreadable);
    assert_eq!(config.text, ALL);
    assert_eq!(config.content_hash, parse(ALL).unwrap().content_hash);
    assert!(config.nested_files().is_empty());
}

/// Owner ruling 2026-12-17: a nested app's own rules file applies with no root rules file.
/// It governs its app; every other file is ungoverned, with no `$layers` row. With neither a
/// root file nor a nested file there are no rules, and a root file added later reads the
/// nested files outside in, as always.
#[test]
fn a_nested_file_governs_without_a_root_file() {
    let shot = layered();
    let dir = tempfile::tempdir().unwrap();
    let write = |path: &str, text: &str| {
        let path = dir.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    let load = || load_bundle(dir.path(), || Ok(shot.manifests.clone())).unwrap();
    assert!(load().is_none(), "no rules file at all is no rules");
    write(NESTED, TWO);
    let config = load().expect("a nested file alone is rules");
    assert_eq!(config.root_text(), None);
    let (data, layers) = evaluated(&config, &shot).unwrap();
    assert_eq!(layer(&layers, "inner/src/lib.rs"), Some("inner:api"));
    assert_eq!(layer(&layers, "src/lib.rs"), None);
    let up = row(&data, "$layers", "inner/src/b.rs", "inner/src/lib.rs");
    assert_eq!(up["status"], "deviates");
    assert_eq!(data["counts"]["deviates"], 1);
    let sources: Vec<String> = super::access_tests::rows(&data, "instances", "$layers")
        .into_iter()
        .map(|(source, _, _)| source)
        .collect();
    assert!(
        sources.iter().all(|source| source.starts_with("inner/")),
        "{sources:?}"
    );
    // Its identity covers the nested file, and differs from a root file that declares nothing.
    let alone = config.content_hash.clone();
    write(NESTED, &TWO.replace("order = 2", "order = 3"));
    let edited = load().unwrap().content_hash;
    assert_ne!(edited, alone);
    write(RULES_PATH, "version = 1\n");
    let empty_root = load().unwrap().content_hash;
    assert_ne!(empty_root, edited);
    // A root file added later: outside in, as always. Its hidden layer absorbs `inner`, whose
    // file is then not read.
    write(
        RULES_PATH,
        "version = 1\n[layers.tools]\norder = 1\ndisplay = \"hidden\"\npaths = [\"inner/**\"]\n",
    );
    let absorbing = load().unwrap();
    assert!(absorbing.root_text().is_some());
    assert!(absorbing.nested_file("inner").is_none());
    write(RULES_PATH, ALL);
    let both = load().unwrap();
    assert!(both.nested_file("inner").is_some());
    let (data, layers) = evaluated(&both, &shot).unwrap();
    assert_eq!(layer(&layers, "src/lib.rs"), Some("all"));
    // The nested file still judges its own pair; the root file's layer adds no deviation.
    assert_eq!(data["counts"]["deviates"], 1);
}
