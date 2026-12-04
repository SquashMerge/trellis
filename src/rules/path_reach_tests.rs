//! #1271: native path reach sites. A Cargo `path` dependency, a `#[path = "..."]` module and
//! an `include!("...")` reach a Rust module by its file path; each is an `import` site that
//! `$layers`, `$non_production` and access rules judge, or `unknown` with a named reason.
use super::access::NON_PRODUCTION;
use super::access_tests::{check, rows};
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

/// The member `crates/app` and a `production = false` spike layer outside the members.
const RULES: &str = "version=1\n[layers.core]\norder=1\npaths=['crates/**']\n[layers.spike]\nproduction=false\norder=0\npaths=['spike/**']\n";
const ROOT: &str = "[workspace]\nmembers = [\"crates/app\"]\n";

/// The workspace with `app` as the member's manifest tables and `lib` as its library root,
/// and the spike crates `m0`, `m1` and the files `spike/x.rs` and `spike/y.rs`.
fn workspace(app: &str, lib: &str, extra: &[(&str, &str)]) -> Snapshot {
    let app = package("app", app);
    let m0 = package("m0", "");
    let m1 = package("m1", "");
    let mut files = vec![
        ("Cargo.toml", ROOT),
        ("crates/app/Cargo.toml", app.as_str()),
        ("crates/app/src/lib.rs", lib),
        ("spike/m0/Cargo.toml", m0.as_str()),
        ("spike/m0/src/lib.rs", "pub fn run() {}\n"),
        ("spike/m1/Cargo.toml", m1.as_str()),
        ("spike/m1/src/lib.rs", "pub fn run() {}\n"),
        ("spike/x.rs", "pub fn x() {}\n"),
        ("spike/y.rs", "pub fn y() {}\n"),
    ];
    files.retain(|(path, _)| extra.iter().all(|(other, _)| other != path));
    files.extend_from_slice(extra);
    snapshot(&files)
}

/// The references of every source.
fn references(snapshot: &Snapshot) -> Value {
    crate::references::project(snapshot, &[], 5, &mut || Ok(()))
        .unwrap()
        .data
}

/// The one row of `rule` in `field` from `source` to `destination`.
fn instance<'a>(
    data: &'a Value,
    field: &str,
    rule: &str,
    source: &str,
    destination: &str,
) -> &'a Value {
    let found: Vec<_> = data[field]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| {
            row["rule"] == rule
                && row["target"]["path"] == source
                && row["destination"]["path"] == destination
        })
        .collect();
    assert_eq!(found.len(), 1, "{rule} {source} -> {destination}: {data}");
    found[0]
}

/// The unresolved sites of `source` whose spelling is `spelling`, with their reasons.
fn unresolved<'a>(data: &'a Value, source: &str, spelling: &str) -> Vec<&'a str> {
    data["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["source"]["path"] == source && row["site"]["spelling"] == spelling)
        .map(|row| row["reason"].as_str().unwrap())
        .collect()
}

/// The edge of `role` (`production` or `tests`) from `source` to `target`.
fn edge<'a>(data: &'a Value, role: &str, source: &str, target: &str) -> Option<&'a Value> {
    data[role]
        .as_array()
        .unwrap()
        .iter()
        .find(|edge| edge["source"]["path"] == source && edge["target"]["path"] == target)
}

const LIB: &str = "crates/app/src/lib.rs";

#[test]
fn a_cargo_path_dependency_into_a_production_false_layer_deviates_and_a_dev_one_is_test_only() {
    // Acceptance 1.
    let snapshot = workspace(
        "[dependencies]\nm0 = { path = \"../../spike/m0\" }\n[dev-dependencies]\nm1 = { path = \"../../spike/m1\" }\n",
        "pub fn run() {}\n",
        &[],
    );
    let data = check(RULES, &snapshot);
    let row = instance(
        &data,
        "instances",
        NON_PRODUCTION,
        LIB,
        "spike/m0/src/lib.rs",
    );
    assert_eq!(row["status"], "deviates");
    assert_eq!(row["unresolved"], json!([]));
    assert_eq!(row["referenceCount"], 1);
    assert_eq!(row["kindCounts"]["import"], 1);
    // The site is structural: the manifest is no document, so its range is {0,0}, it has no
    // lines and its spelling is the entry's key as written.
    let evidence = &row["evidence"][0];
    assert_eq!(evidence["range"], json!({"start":0,"end":0}), "{evidence}");
    assert_eq!(evidence["lines"], Value::Null);
    assert_eq!(evidence["spelling"], "m0");
    assert_eq!(evidence["relationKind"], "import");
    assert_eq!(evidence["kind"], "structuralReference");
    let module = &snapshot
        .documents
        .iter()
        .find(|doc| doc.key.path == LIB)
        .unwrap()
        .declarations
        .iter()
        .find(|d| d.kind == "module" && d.ancestors.is_empty())
        .unwrap()
        .syntax_id;
    assert_eq!(evidence["syntaxId"], json!(module));
    // `$layers` judges the same edge by order, beside it.
    instance(&data, "instances", "$layers", LIB, "spike/m0/src/lib.rs");
    // The dev-table entry has the test role.
    let dev = instance(
        &data,
        "testOnly",
        NON_PRODUCTION,
        LIB,
        "spike/m1/src/lib.rs",
    );
    assert_eq!(dev["unresolved"], json!(["test_only"]));
    assert_eq!(dev["evidence"][0]["spelling"], "m1");
    assert!(
        rows(&data, "instances", NON_PRODUCTION)
            .iter()
            .all(|(_, destination, _)| destination != "spike/m1/src/lib.rs")
    );
}

#[test]
fn cargo_build_target_inherited_and_lib_path_entries_are_sites() {
    let root = "[workspace]\nmembers = [\"crates/app\"]\n[workspace.dependencies]\nshared = { path = \"spike/m1\" }\n";
    let app = package(
        "app",
        "[build-dependencies]\nm0 = { path = \"../../spike/m0\" }\n[target.'cfg(unix)'.dependencies]\nshared = { workspace = true }\nlibbed = { path = \"../../spike/libbed\" }\n",
    );
    let libbed = package("libbed", "[lib]\npath = \"code/root.rs\"\n");
    let m0 = package("m0", "");
    let m1 = package("m1", "");
    let snapshot = snapshot(&[
        ("Cargo.toml", root),
        ("crates/app/Cargo.toml", app.as_str()),
        (LIB, "pub fn run() {}\n"),
        ("spike/m0/Cargo.toml", m0.as_str()),
        ("spike/m0/src/lib.rs", "pub fn run() {}\n"),
        ("spike/m1/Cargo.toml", m1.as_str()),
        ("spike/m1/src/lib.rs", "pub fn run() {}\n"),
        ("spike/libbed/Cargo.toml", libbed.as_str()),
        ("spike/libbed/code/root.rs", "pub fn run() {}\n"),
    ]);
    let data = references(&snapshot);
    // A build-table entry is production (#1269's declaration-site rule).
    for (target, spelling) in [
        ("spike/m0/src/lib.rs", "m0"),
        ("spike/m1/src/lib.rs", "shared"),
        ("spike/libbed/code/root.rs", "libbed"),
    ] {
        let edge = edge(&data, "production", LIB, target).unwrap_or_else(|| panic!("{data}"));
        assert_eq!(edge["count"], 1, "{edge}");
        assert_eq!(edge["sites"][0]["spelling"], spelling, "{edge}");
        assert_eq!(edge["sites"][0]["role"], "production", "{edge}");
    }
}

#[test]
fn cargo_path_dependencies_that_reach_no_captured_module_are_unknown_with_named_reasons() {
    let snapshot = workspace(
        "[dependencies]\nnomanifest = { path = \"../../spike/none\" }\nnolib = { path = \"../../spike/nolib\" }\nescapes = { path = \"../../../elsewhere\" }\nabsolute = { path = \"/opt/crate\" }\nnumber = { path = 5 }\nback = { path = \"..\\\\m0\" }\n",
        "pub fn run() {}\n",
        &[
            ("spike/none/src/lib.rs", "pub fn run() {}\n"),
            (
                "spike/nolib/Cargo.toml",
                "[package]\nname = \"nolib\"\nversion = \"0.1.0\"\n",
            ),
        ],
    );
    let data = references(&snapshot);
    for (spelling, reason) in [
        ("nomanifest", "rust_path_uncaptured"),
        ("nolib", "rust_path_uncaptured"),
        ("escapes", "rust_path_outside_checkout"),
        ("absolute", "rust_path_outside_checkout"),
        ("number", "rust_path_unnormalized"),
        ("back", "rust_path_unnormalized"),
    ] {
        assert_eq!(
            unresolved(&data, LIB, spelling),
            [reason],
            "{spelling}: {data}"
        );
    }
    // In rules, each is a `$layers` unknown of the crate root, with the same site shape.
    let data = check(RULES, &snapshot);
    let row = data["instances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["rule"] == "$layers" && row["status"] == "unknown")
        .unwrap();
    assert!(
        row["evidence"]
            .as_array()
            .unwrap()
            .iter()
            .all(|evidence| evidence["range"] == json!({"start":0,"end":0}))
    );
    assert!(
        row["unresolved"]
            .as_array()
            .unwrap()
            .contains(&json!("rust_path_outside_checkout"))
    );
}

#[test]
fn a_path_module_into_a_production_false_layer_deviates_and_a_test_one_is_test_only() {
    // Acceptance 2. The test module's `cfg(test)` is written after its `#[path]`: the site
    // takes the role of the whole `mod` item.
    let lib = "#[path = \"../../../spike/x.rs\"]\nmod x;\n#[path = \"../../../spike/y.rs\"]\n#[cfg(test)]\nmod y;\n";
    let data = check(RULES, &workspace("", lib, &[]));
    let row = instance(&data, "instances", NON_PRODUCTION, LIB, "spike/x.rs");
    assert_eq!(row["status"], "deviates");
    let evidence = &row["evidence"][0];
    assert_eq!(
        evidence["spelling"], "#[path = \"../../../spike/x.rs\"]",
        "{evidence}"
    );
    assert_eq!(evidence["range"], json!({"start":0,"end":31}));
    assert_eq!(evidence["lines"], json!({"start":1,"end":1}));
    assert_eq!(evidence["relationKind"], "import");
    let test = instance(&data, "testOnly", NON_PRODUCTION, LIB, "spike/y.rs");
    assert_eq!(test["unresolved"], json!(["test_only"]));
}

#[test]
fn an_include_of_an_uncaptured_path_is_unknown_with_the_named_reason() {
    // Acceptance 3.
    let lib = "include!(\"../../../spike/gone.rs\");\npub fn run() {}\n";
    let snapshot = workspace("", lib, &[]);
    let data = references(&snapshot);
    assert_eq!(
        unresolved(&data, LIB, "include!(\"../../../spike/gone.rs\")"),
        ["rust_path_uncaptured"]
    );
    let data = check(RULES, &snapshot);
    let row = data["instances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["rule"] == "$layers" && row["target"]["path"] == LIB)
        .unwrap();
    assert_eq!(row["status"], "unknown");
    assert_eq!(row["unresolved"], json!(["rust_path_uncaptured"]));
}

#[test]
fn an_include_of_a_captured_module_reaches_it_with_the_role_of_its_item() {
    let lib = "include!(\"../../../spike/x.rs\");\n#[cfg(test)]\nfn t() { include!(\"../../../spike/y.rs\"); }\n";
    let data = check(RULES, &workspace("", lib, &[]));
    let row = instance(&data, "instances", NON_PRODUCTION, LIB, "spike/x.rs");
    assert_eq!(row["status"], "deviates");
    assert_eq!(row["evidence"][0]["relationKind"], "import");
    let test = instance(&data, "testOnly", NON_PRODUCTION, LIB, "spike/y.rs");
    assert_eq!(test["unresolved"], json!(["test_only"]));
}

#[test]
fn comments_among_include_arguments_are_no_arguments() {
    // rustc accepts a line or block comment before or after the literal, as it accepts the
    // plain and raw controls. A doc comment is a `#[doc]` attribute token, which it rejects.
    let lib = concat!(
        "include!(\"../../../spike/x.rs\");\n",
        "include!(r#\"../../../spike/y.rs\"#);\n",
        "include!(/* file */ \"../../../spike/b.rs\");\n",
        "include!(\"../../../spike/c.rs\", /* trailing */);\n",
        "include!(// line\n\"../../../spike/d.rs\");\n",
        "include!(/** doc */ \"../../../spike/e.rs\");\n",
    );
    let extra = [
        ("spike/b.rs", "pub fn b() {}\n"),
        ("spike/c.rs", "pub fn c() {}\n"),
        ("spike/d.rs", "pub fn d() {}\n"),
        ("spike/e.rs", "pub fn e() {}\n"),
    ];
    let data = references(&workspace("", lib, &extra));
    for target in [
        "spike/x.rs",
        "spike/y.rs",
        "spike/b.rs",
        "spike/c.rs",
        "spike/d.rs",
    ] {
        let edge = edge(&data, "production", LIB, target).unwrap_or_else(|| panic!("{data}"));
        assert_eq!(edge["count"], 1, "{edge}");
    }
    assert_eq!(
        unresolved(&data, LIB, "include!(/** doc */ \"../../../spike/e.rs\")"),
        ["rust_path_unnormalized"]
    );
    assert!(edge(&data, "production", LIB, "spike/e.rs").is_none());
}

#[test]
fn path_and_include_sites_name_why_they_reach_no_module() {
    let lib = concat!(
        "#[path = \"../../../../x.rs\"]\nmod escapes;\n",
        "#[path = \"/x.rs\"]\nmod absolute;\n",
        "#[path = \"a\\\\b.rs\"]\nmod escaped;\n",
        "include!(concat!(env!(\"OUT_DIR\"), \"/gen.rs\"));\n",
        "#[path = \"inline\"]\nmod inline { #[path = \"a.rs\"] mod a; }\n",
        "fn f() { #[path = \"b.rs\"] mod b; }\n",
        "#[path = \"../../../spike/data.txt\"]\nmod data;\n",
    );
    let data = references(&workspace("", lib, &[("spike/data.txt", "text\n")]));
    for (spelling, reason) in [
        (
            "#[path = \"../../../../x.rs\"]",
            "rust_path_outside_checkout",
        ),
        ("#[path = \"/x.rs\"]", "rust_path_outside_checkout"),
        ("#[path = \"a\\\\b.rs\"]", "rust_path_unnormalized"),
        (
            "include!(concat!(env!(\"OUT_DIR\"), \"/gen.rs\"))",
            "rust_path_unnormalized",
        ),
        ("#[path = \"inline\"]", "rust_path_base_unproved"),
        ("#[path = \"a.rs\"]", "rust_path_base_unproved"),
        ("#[path = \"b.rs\"]", "rust_path_base_unproved"),
        (
            "#[path = \"../../../spike/data.txt\"]",
            "rust_path_uncaptured",
        ),
    ] {
        assert_eq!(
            unresolved(&data, LIB, spelling),
            [reason],
            "{spelling}: {data}"
        );
    }
}

#[test]
fn an_include_not_proved_to_be_the_standard_librarys_is_unknown() {
    // A checkout that defines its own `include!` gives the bare name another meaning.
    let lib = "macro_rules! include { ($p:expr) => {}; }\ninclude!(\"../../../spike/x.rs\");\n";
    let data = references(&workspace("", lib, &[]));
    assert_eq!(
        unresolved(&data, LIB, "include!(\"../../../spike/x.rs\")"),
        ["rust_name_unproved"]
    );
    assert!(edge(&data, "production", LIB, "spike/x.rs").is_none());
    // A path spelling is read from the call's own scope, which the call makes opaque.
    let lib = "fn f() { std::include!(\"../../../spike/x.rs\"); }\n";
    let data = references(&workspace("", lib, &[]));
    assert_eq!(
        unresolved(&data, LIB, "std::include!(\"../../../spike/x.rs\")"),
        ["rust_name_unproved"]
    );
    // Another macro of that last name is no site at all.
    let lib = "my::include!(\"../../../spike/x.rs\");\n";
    let data = references(&workspace("", lib, &[]));
    assert!(unresolved(&data, LIB, "my::include!(\"../../../spike/x.rs\")").is_empty());
    assert!(edge(&data, "production", LIB, "spike/x.rs").is_none());
}

#[test]
fn reach_sites_do_not_feed_crate_ownership_or_edition_proofs() {
    // Acceptance 4. `spike/x.rs` is reached by `#[path]` and `spike/m0` is a path
    // dependency outside the members: neither becomes part of a proved crate. The member's
    // own crate is of edition 2021, and a 2015 crate that pulls its root in by `#[path]` does
    // not change how its `use` paths read (the #1165 limit).
    let lib = "#[path = \"../../../spike/x.rs\"]\nmod x;\nmod parse;\npub use parse::parse;\nuse m0::run;\n";
    let parse = "pub fn parse() {}\n";
    let x = "use crate::parse::parse;\npub fn x() { parse(); }\n";
    let other = "[package]\nname = \"other\"\nversion = \"0.1.0\"\nedition = \"2015\"\n";
    let plain = workspace(
        "[dependencies]\nm0 = { path = \"../../spike/m0\" }\n",
        lib,
        &[("crates/app/src/parse.rs", parse), ("spike/x.rs", x)],
    );
    let pulled = workspace(
        "[dependencies]\nm0 = { path = \"../../spike/m0\" }\n",
        lib,
        &[
            ("crates/app/src/parse.rs", parse),
            ("spike/x.rs", x),
            ("other/Cargo.toml", other),
            (
                "other/src/lib.rs",
                "#[path = \"../../crates/app/src/lib.rs\"]\nmod app;\n",
            ),
        ],
    );
    for snapshot in [&plain, &pulled] {
        let data = references(snapshot);
        // The re-export sharing its module's name resolves under the member's edition proof.
        assert!(edge(&data, "production", LIB, "crates/app/src/parse.rs").is_some());
        assert!(unresolved(&data, LIB, "parse::parse").is_empty(), "{data}");
        // The `#[path]` target has no proved owner, so its own paths stay unknown.
        assert_eq!(
            unresolved(&data, "spike/x.rs", "crate::parse::parse"),
            ["rust_module_ownership_unproved"],
            "{data}"
        );
        // The path dependency binds no name: `use m0::run` reaches no module. Its one edge
        // is the Cargo site.
        let dependency = edge(&data, "production", LIB, "spike/m0/src/lib.rs").unwrap();
        assert_eq!(dependency["count"], 1, "{dependency}");
        assert_eq!(dependency["sites"][0]["spelling"], "m0");
        assert!(!unresolved(&data, LIB, "m0::run").is_empty(), "{data}");
    }
}
