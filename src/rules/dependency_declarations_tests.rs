//! #1269: the Rust dependency-declaration policy. `declarations = true` on a `deny` entry,
//! the `declare_only_in` access-rule mode, what counts as a declaration, and validation.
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

/// A member manifest of package `name` with `tables` after `[package]`.
fn member(name: &str, tables: &str) -> String {
    format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n{tables}")
}

const ROOT: &str = r#"[workspace]
members = ["crates/*"]
exclude = ["crates/excluded"]
[workspace.dependencies]
axum = "0.7"
tokio = "1"
"#;

const DENY: &str = r#"version = 1
[external_policy]
deny = [
  { language = "rust", package = "axum", stdlib = false, declarations = true },
  { language = "rust", package = "tokio", stdlib = false, declarations = true },
]
"#;

/// Every declaration form of `axum`, one member each, and packages that are no members.
fn forms() -> Snapshot {
    let members = [
        ("plain", "[dependencies]\naxum = \"0.7\"\n"),
        ("dev", "[dev-dependencies]\naxum = \"0.7\"\n"),
        ("devlegacy", "[dev_dependencies]\naxum = \"0.7\"\n"),
        ("builder", "[build-dependencies]\naxum = \"0.7\"\n"),
        ("buildlegacy", "[build_dependencies]\naxum = \"0.7\"\n"),
        ("inherited", "[dependencies]\naxum = { workspace = true }\n"),
        (
            "renamed",
            "[dependencies]\nweb = { package = \"axum\", version = \"0.7\" }\n",
        ),
        (
            "targeted",
            "[target.'cfg(unix)'.dependencies]\naxum = \"0.7\"\n",
        ),
        ("excluded", "[dependencies]\naxum = \"0.7\"\n"),
        // A path dependency is an in-repo crate, never a package.
        ("local", "[dependencies]\naxum = { path = \"../plain\" }\n"),
    ];
    let manifests: Vec<(String, String)> = members
        .iter()
        .map(|(name, tables)| (format!("crates/{name}/Cargo.toml"), member(name, tables)))
        .collect();
    let mut files: Vec<(&str, &str)> = vec![("Cargo.toml", ROOT)];
    let sources: Vec<String> = members
        .iter()
        .map(|(name, _)| format!("crates/{name}/src/lib.rs"))
        .collect();
    for ((path, text), source) in manifests.iter().zip(&sources) {
        files.push((path.as_str(), text.as_str()));
        // Nothing imports axum: a declaration alone is the instance.
        files.push((source.as_str(), "pub fn run() {}\n"));
    }
    let other = member("other", "[dependencies]\naxum = \"0.7\"\n");
    files.push(("other/Cargo.toml", other.as_str()));
    files.push(("other/src/lib.rs", "pub fn run() {}\n"));
    snapshot(&files)
}

/// Acceptance 1, 2 and 4: each declaration form deviates under `$declarations` from its
/// member's crate root, a dev-table declaration is test-only, and neither a
/// `[workspace.dependencies]` entry alone nor an excluded, non-member or path entry is one.
#[test]
fn every_declaration_form_of_a_denied_package_deviates_from_its_crate_root() {
    let data = check(DENY, &forms());
    let lib = |name: &str| format!("crates/{name}/src/lib.rs");
    let production: Vec<_> = rows(&data, "instances", DECLARATIONS);
    let expected: Vec<_> = [
        "builder",
        "buildlegacy",
        "inherited",
        "plain",
        "renamed",
        "targeted",
    ]
    .iter()
    .map(|name| (lib(name), "axum".to_owned(), "deviates".to_owned()))
    .collect();
    assert_eq!(production, expected, "{data}");
    assert_eq!(
        rows(&data, "testOnly", DECLARATIONS),
        ["dev", "devlegacy"]
            .iter()
            .map(|name| (lib(name), "axum".to_owned(), "deviates".to_owned()))
            .collect::<Vec<_>>()
    );
    // 4. `tokio` is only a `[workspace.dependencies]` entry: no instance anywhere.
    for field in ["instances", "testOnly"] {
        assert!(
            !data[field]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["destination"]["package"] == "tokio"),
            "{data}"
        );
    }
    // Nothing imports axum, so there is no `$external` row: only declarations.
    assert_eq!(rows(&data, "instances", "$external"), vec![]);
    let plain = data["instances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["rule"] == DECLARATIONS && row["target"]["path"] == lib("plain"))
        .unwrap();
    assert_eq!(plain["evidence"], json!([]));
    assert_eq!(plain["referenceCount"], 0);
    assert_eq!(plain["unresolved"], json!([]));
    assert_eq!(plain["target"]["language"], "rust");
    assert!(
        plain["target"]["sid"]
            .as_str()
            .unwrap()
            .starts_with("sid:v1:")
    );
    assert_eq!(
        plain["destination"],
        json!({"kind":"externalPackage","sourceSetId":plain["target"]["sourceSetId"],
            "language":"rust","package":"axum","standardLibrary":false})
    );
    let test = &data["testOnly"][0];
    assert_eq!(test["unresolved"], json!(["test_only"]));
    assert_eq!(data["counts"]["deviates"], 6);
    assert_eq!(data["testCounts"]["deviates"], 2);
    // The manifest rows travel as the package's ManifestEvidence: one per declaration, and
    // the inherited one with the root's `[workspace.dependencies]` entry too.
    let packages = data["externalPackages"].as_array().unwrap();
    assert_eq!(packages.len(), 1, "{data}");
    let evidence = packages[0]["evidence"].as_array().unwrap();
    let rows: BTreeSet<(String, String, String, String)> = evidence
        .iter()
        .map(|item| {
            assert_eq!(item["kind"], "manifest");
            (
                item["path"].as_str().unwrap().to_owned(),
                item["section"].as_str().unwrap().to_owned(),
                item["key"].as_str().unwrap().to_owned(),
                item["versionConstraint"].to_string(),
            )
        })
        .collect();
    let row = |path: &str, section: &str, key: &str, version: Value| {
        (
            path.to_owned(),
            section.to_owned(),
            key.to_owned(),
            version.to_string(),
        )
    };
    for expected in [
        row(
            "crates/plain/Cargo.toml",
            "dependencies",
            "axum",
            json!("0.7"),
        ),
        row(
            "crates/dev/Cargo.toml",
            "dev-dependencies",
            "axum",
            json!("0.7"),
        ),
        row(
            "crates/devlegacy/Cargo.toml",
            "dev_dependencies",
            "axum",
            json!("0.7"),
        ),
        row(
            "crates/builder/Cargo.toml",
            "build-dependencies",
            "axum",
            json!("0.7"),
        ),
        row(
            "crates/inherited/Cargo.toml",
            "dependencies",
            "axum",
            Value::Null,
        ),
        row("Cargo.toml", "workspace.dependencies", "axum", json!("0.7")),
        row(
            "crates/renamed/Cargo.toml",
            "dependencies",
            "web",
            json!("0.7"),
        ),
        row(
            "crates/targeted/Cargo.toml",
            "target.cfg(unix).dependencies",
            "axum",
            json!("0.7"),
        ),
    ] {
        assert!(rows.contains(&expected), "{expected:?}: {rows:?}");
    }
    assert_eq!(rows.len(), 9, "{rows:?}");
}

/// A source filter narrows declaration instances by their crate root, as any source.
#[test]
fn source_paths_narrow_declarations_by_crate_root() {
    let data = check_paths(DENY, &forms(), &["crates/plain/**".to_owned()]);
    assert_eq!(
        rows(&data, "instances", DECLARATIONS),
        [(
            "crates/plain/src/lib.rs".to_owned(),
            "axum".to_owned(),
            "deviates".to_owned()
        )]
    );
    assert_eq!(rows(&data, "testOnly", DECLARATIONS), vec![]);
    // The descriptor keeps only the selected member's declaration.
    let evidence = data["externalPackages"][0]["evidence"].as_array().unwrap();
    assert_eq!(evidence.len(), 1, "{data}");
}

/// A member whose crate roots are not indexed gives no instance; one with only a binary
/// root gives its instance from `src/main.rs`; without `declarations` a deny entry judges no
/// declaration.
#[test]
fn the_target_is_the_library_root_else_the_binary_root() {
    let cli = member("cli", "[dependencies]\naxum = \"0.7\"\n");
    let both = member("both", "[dependencies]\naxum = \"0.7\"\n");
    let bare = member("bare", "[dependencies]\naxum = \"0.7\"\n");
    let files = [
        ("Cargo.toml", ROOT),
        ("crates/cli/Cargo.toml", cli.as_str()),
        ("crates/cli/src/main.rs", "fn main() {}\n"),
        ("crates/both/Cargo.toml", both.as_str()),
        ("crates/both/src/main.rs", "fn main() {}\n"),
        ("crates/both/src/lib.rs", "pub fn run() {}\n"),
        ("crates/bare/Cargo.toml", bare.as_str()),
        ("crates/bare/README.rs", "// not a crate root\n"),
    ];
    let snapshot = snapshot(&files);
    let data = check(DENY, &snapshot);
    assert_eq!(
        rows(&data, "instances", DECLARATIONS),
        [
            (
                "crates/both/src/lib.rs".to_owned(),
                "axum".to_owned(),
                "deviates".to_owned()
            ),
            (
                "crates/cli/src/main.rs".to_owned(),
                "axum".to_owned(),
                "deviates".to_owned()
            ),
        ],
        "{data}"
    );
    let plain = DENY.replace(", declarations = true", "");
    let data = check(&plain, &snapshot);
    assert_eq!(rows(&data, "instances", DECLARATIONS), vec![]);
    assert_eq!(data["externalPackages"], json!([]));
}

const JS_ENGINE: &str = r#"version = 1
[[access_rules]]
id = "js-engine-only-in-daemon"
select = [{ language = "rust", package = "rquickjs", stdlib = false }]
declare_only_in = ["combined"]
"#;

fn engines() -> Snapshot {
    let combined = member("combined", "[dependencies]\nrquickjs = \"0.6\"\n");
    let cli = member(
        "cli",
        "[dependencies]\njs = { package = \"rquickjs\", version = \"0.6\" }\n[dev-dependencies]\nrquickjs = \"0.6\"\n",
    );
    // A member with no crate root of its own, which declares nothing selected.
    let docs = member("docs", "[dependencies]\nserde = \"1\"\n");
    snapshot(&[
        ("Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n"),
        ("crates/combined/Cargo.toml", combined.as_str()),
        (
            "crates/combined/src/lib.rs",
            "use rquickjs::Runtime;\npub fn run(_: Runtime) {}\n",
        ),
        ("crates/cli/Cargo.toml", cli.as_str()),
        (
            "crates/cli/src/lib.rs",
            "use js::Runtime;\npub fn run(_: Runtime) {}\n",
        ),
        ("crates/docs/Cargo.toml", docs.as_str()),
    ])
}

/// Acceptance 3: a declaration by a member outside `declare_only_in` deviates, one by a
/// listed member conforms, and the rule judges no reference edge.
#[test]
fn declare_only_in_judges_each_members_declaration() {
    let data = check(JS_ENGINE, &engines());
    let rule = "js-engine-only-in-daemon";
    assert_eq!(
        rows(&data, "instances", rule),
        [
            (
                "crates/cli/src/lib.rs".to_owned(),
                "rquickjs".to_owned(),
                "deviates".to_owned()
            ),
            (
                "crates/combined/src/lib.rs".to_owned(),
                "rquickjs".to_owned(),
                "conforms".to_owned()
            ),
        ],
        "{data}"
    );
    assert_eq!(
        rows(&data, "testOnly", rule),
        [(
            "crates/cli/src/lib.rs".to_owned(),
            "rquickjs".to_owned(),
            "deviates".to_owned()
        )]
    );
    // Both members use rquickjs too, but each row is a declaration: no evidence.
    for field in ["instances", "testOnly"] {
        for row in data[field].as_array().unwrap() {
            assert_eq!(row["evidence"], json!([]), "{row}");
            assert_eq!(row["referenceCount"], 0, "{row}");
        }
    }
    assert_eq!(data["counts"]["deviates"], 1);
    assert_eq!(data["counts"]["conforms"], 1);
}

/// Acceptance 5: an unknown `declare_only_in` name is a located `invalid_rules` error,
/// checked against the snapshot's members. An excluded package is no member.
#[test]
fn an_unknown_declare_only_in_member_is_a_located_error() {
    let snapshot = engines();
    for name in ["nope", "rquickjs"] {
        let text = JS_ENGINE.replace("[\"combined\"]", &format!("[\"combined\", \"{name}\"]"));
        let config = parse(&text).unwrap();
        let refs = project_for_rules(&[&config], &snapshot, &[], None, None, &[], 5, &mut || {
            Ok(())
        })
        .unwrap();
        let error = evaluate(&config, &snapshot, &refs, &[], &mut || Ok(())).unwrap_err();
        let d = diagnostic(&error).unwrap_or_else(|| panic!("{error}"));
        assert_eq!(d["code"], "invalid_rules");
        assert_eq!(d["kind"], "reference", "{d}");
        assert_eq!(d["line"], 5, "{d}");
        let at = d["range"]["start"].as_u64().unwrap() as usize;
        assert!(text[at..].starts_with(&format!("\"{name}\"")), "{d}");
    }
    // A member with no crate root of its own is still a member.
    let text = JS_ENGINE.replace("[\"combined\"]", "[\"combined\", \"docs\"]");
    let data = check(&text, &snapshot);
    assert_eq!(data["counts"]["deviates"], 1);
}

/// The located parse error of `text`: its kind and line.
fn invalid(text: &str) -> (String, usize) {
    let error = parse(text).err().expect("expected invalid rules");
    let d = diagnostic(&error).unwrap();
    (
        d["kind"].as_str().unwrap().to_owned(),
        d["line"].as_u64().unwrap() as usize,
    )
}

/// Acceptance 5: `declarations` placement and `declare_only_in` shapes.
#[test]
fn declaration_policy_placement_is_validated() {
    let deny = |entry: &str| format!("version = 1\n[external_policy]\ndeny = [\n  {entry},\n]\n");
    // On a layer's `external`, in any value.
    for value in ["true", "false"] {
        let text = format!(
            "version = 1\n[layers.web]\norder = 1\nexternal = [{{ language = \"rust\", package = \"axum\", stdlib = false, declarations = {value} }}]\n"
        );
        assert_eq!(invalid(&text), ("selector".into(), 4), "{text}");
    }
    // With `stdlib = true`, or on a package that is not Rust.
    for entry in [
        "{ language = \"rust\", package = \"std\", stdlib = true, declarations = true }",
        "{ language = \"rust\", package = \"core\", stdlib = true, declarations = false }",
        "{ language = \"javascript\", package = \"left-pad\", stdlib = false, declarations = true }",
    ] {
        assert_eq!(invalid(&deny(entry)), ("selector".into(), 4), "{entry}");
    }
    // Not a boolean.
    assert_eq!(
        invalid(&deny(
            "{ language = \"rust\", package = \"axum\", stdlib = false, declarations = \"yes\" }"
        ))
        .0,
        "schema"
    );
    // `declarations = false` on a deny entry is the plain ban.
    assert!(
        parse(&deny(
            "{ language = \"rust\", package = \"axum\", stdlib = false, declarations = false }"
        ))
        .is_ok()
    );
    let access = |select: &str, rest: &str| {
        format!(
            "version = 1\n[layers.web]\norder = 1\npaths = [\"src/**\"]\n[[access_rules]]\nid = \"r\"\nselect = [{select}]\n{rest}\n"
        )
    };
    let rust = "{ language = \"rust\", package = \"axum\", stdlib = false }";
    for select in [
        "{ layer = \"web\" }",
        "{ language = \"rust\", package = \"std\", stdlib = true }",
        "{ language = \"typescript\", npm_scope = \"@tauri-apps\", stdlib = false }",
        "{ language = \"javascript\", package = \"left-pad\", stdlib = false }",
    ] {
        let text = access(&format!("{rust}, {select}"), "declare_only_in = [\"app\"]");
        assert_eq!(invalid(&text), ("selector".into(), 8), "{select}");
    }
    for rest in [
        "declare_only_in = [\"app\"]\nallow_only_from = [\"web\"]",
        "forbid_from = [\"web\"]\ndeclare_only_in = [\"app\"]",
    ] {
        let text = access(rust, rest);
        let line = 8 + rest.lines().position(|l| l.starts_with("declare")).unwrap();
        assert_eq!(invalid(&text), ("schema".into(), line), "{rest}");
    }
    assert_eq!(
        invalid(&access(rust, "declare_only_in = []")),
        ("schema".into(), 8)
    );
    let many = (0..1025)
        .map(|n| format!("\"m{n}\""))
        .collect::<Vec<_>>()
        .join(", ");
    assert_eq!(
        invalid(&access(rust, &format!("declare_only_in = [{many}]"))).0,
        "too_large"
    );
    assert!(parse(&access(rust, "declare_only_in = [\"app\"]")).is_ok());
}

/// The rules diff identifies a declaration as a pair from its crate root to its package, and
/// a declaration that appears is new even when the crate root's evidence is weaker at the
/// base: it follows from the manifests alone.
#[test]
fn the_rules_diff_sees_declarations_as_definite_pairs() {
    let source = "crates/app/src/lib.rs";
    let manifest = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
    let base_files = [
        ("Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n"),
        ("crates/app/Cargo.toml", manifest),
        // The base's crate root has an unresolved reference the head's does not.
        (source, "use crate::missing::Thing;\npub fn run() {}\n"),
    ];
    let declared = format!("{manifest}[dependencies]\naxum = \"0.7\"\n");
    let head_files = [
        base_files[0],
        ("crates/app/Cargo.toml", declared.as_str()),
        (source, "pub fn run() {}\n"),
    ];
    // With a layer, the unresolved reference is an unknown `$layers` instance.
    let rules = format!("{DENY}[layers.app]\norder = 1\npaths = [\"crates/**\"]\n");
    let base = check(&rules, &snapshot(&base_files));
    let head = check(&rules, &snapshot(&head_files));
    assert_eq!(base["counts"]["unknown"], 1, "{base}");
    let standing = BTreeMap::new();
    fn side<'a>(
        check: &'a Value,
        standing: &'a BTreeMap<DocumentPath, SemanticStanding>,
    ) -> DiffSide<'a> {
        DiffSide {
            check,
            standing,
            workspace: None,
            guards: None,
            explain: true,
        }
    }
    let answer = diff(side(&base, &standing), side(&head, &standing), &mut || {
        Ok(())
    })
    .unwrap();
    assert_eq!(answer["counts"]["new"], 1, "{answer}");
    assert_eq!(answer["counts"]["unconfirmed"], 0, "{answer}");
    let change = &answer["new"][0];
    assert_eq!(change["rule"], DECLARATIONS);
    assert_eq!(change["source"], json!({"language":"rust","path":source}));
    assert_eq!(
        change["destination"],
        json!({"kind":"externalPackage","language":"rust","package":"axum","standardLibrary":false})
    );
    assert!(change["sid"].is_null());
    assert_eq!(change["head"]["referenceCount"], 0);
    assert_eq!(
        change["nextCall"]["arguments"]["instance"]["destination"]["package"],
        "axum"
    );
    // Reversed, it is fixed.
    let answer = diff(side(&head, &standing), side(&base, &standing), &mut || {
        Ok(())
    })
    .unwrap();
    assert_eq!(answer["counts"]["fixed"], 1, "{answer}");
    assert_eq!(answer["counts"]["unconfirmed"], 0, "{answer}");
}

/// The explain of a declaration instance selects it by its destination and keeps the
/// package's manifest evidence.
#[test]
fn explain_selects_a_declaration_by_its_destination() {
    let data = check(DENY, &forms());
    let row = data["instances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["target"]["path"] == "crates/plain/src/lib.rs")
        .unwrap()
        .clone();
    let explained = explain(
        data.clone(),
        DECLARATIONS,
        &row["target"],
        Some(&row["destination"]),
        &mut || Ok(()),
    )
    .unwrap();
    assert_eq!(explained["instances"], json!([row]));
    assert_eq!(
        explained["externalPackages"][0]["identity"],
        row["destination"]
    );
    let error = explain(data, DECLARATIONS, &row["target"], None, &mut || Ok(())).unwrap_err();
    assert_eq!(error.to_string(), "not_found: rule instance");
}

/// An empty `declare_only_in` is a located `invalid_rules` error: a rule must name a member.
#[test]
fn an_empty_declare_only_in_is_a_located_error() {
    let text = JS_ENGINE.replace("[\"combined\"]", "[]");
    let error = parse(&text).err().expect("expected invalid rules");
    let d = diagnostic(&error).unwrap();
    assert_eq!(d["code"], "invalid_rules");
    assert_eq!(d["kind"], "schema", "{d}");
    assert_eq!(d["line"], 5, "{d}");
    assert_eq!(d["message"], "declare_only_in must not be empty");
}

const WORKSPACE: &str =
    "[workspace]\nmembers = [\"crates/*\"]\n[workspace.dependencies]\naxum = \"0.7\"\n";
const LIB: &str = "crates/app/src/lib.rs";

/// A workspace whose member `app` has `tables`, and whose root manifest is `root`.
fn declaring(root: &str, tables: &str) -> Snapshot {
    let manifest = member("app", tables);
    snapshot(&[
        ("Cargo.toml", root),
        ("crates/app/Cargo.toml", manifest.as_str()),
        (LIB, "pub fn run() {}\n"),
    ])
}

/// The rules diff of the checks of two snapshots under `DENY`.
fn diff_of(base: &Snapshot, head: &Snapshot) -> Value {
    let (base, head) = (check(DENY, base), check(DENY, head));
    let standing = BTreeMap::new();
    diff(
        DiffSide {
            check: &base,
            standing: &standing,
            workspace: None,
            guards: None,
            explain: true,
        },
        DiffSide {
            check: &head,
            standing: &standing,
            workspace: None,
            guards: None,
            explain: true,
        },
        &mut || Ok(()),
    )
    .unwrap()
}

/// A member or root manifest that proves nothing is reported, in the limitations and in the
/// CLI payload's `unprovedManifests`, never silently dropped.
#[test]
fn a_manifest_that_proves_nothing_is_reported() {
    let broken = declaring(WORKSPACE, "[dependencies]\naxum = \"0.7\"\nbroken = = 1\n");
    let data = check(DENY, &broken);
    assert_eq!(rows(&data, "instances", DECLARATIONS), vec![]);
    assert_eq!(
        data[UNPROVED_MANIFESTS]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["path"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["crates/app/Cargo.toml"]
    );
    let limitations = data["limitations"].as_array().unwrap();
    assert!(
        limitations.contains(&json!("Declaration rules: 1 Cargo manifest could not be read or proved as a workspace package; its declarations were not judged.")),
        "{limitations:?}"
    );
    assert!(
        limitations
            .iter()
            .filter_map(|text| limitation_codes(text.as_str().unwrap()))
            .flatten()
            .any(|code| code == ("unprovedManifests", 1)),
        "{limitations:?}"
    );
    // A member manifest with no package name proves nothing either; so does a root whose
    // `[workspace]` cannot be read.
    for (root, tables, unproved) in [
        (WORKSPACE, "", "crates/app/Cargo.toml"),
        (
            "[workspace]\nmembers = 1\n",
            "[dependencies]\naxum = \"0.7\"\n",
            "Cargo.toml",
        ),
    ] {
        let manifest = if tables.is_empty() {
            "[package]\nversion = \"0.1.0\"\n".to_owned()
        } else {
            member("app", tables)
        };
        let snapshot = snapshot(&[
            ("Cargo.toml", root),
            ("crates/app/Cargo.toml", manifest.as_str()),
            (LIB, "pub fn run() {}\n"),
        ]);
        let data = check(DENY, &snapshot);
        assert_eq!(data[UNPROVED_MANIFESTS][0]["path"], unproved, "{data}");
    }
    // Without a declaration policy nothing is read, and the list is empty.
    let data = check("version = 1\n", &broken);
    assert_eq!(data[UNPROVED_MANIFESTS], json!([]));
    assert!(
        !data["limitations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l.as_str().unwrap().starts_with("Declaration rules"))
    );
}

/// A declaration that disappears because its member's manifest (direct) or the root's
/// (inherited) stopped proving anything is unconfirmed, not fixed, and one that reappears
/// when the manifest is repaired is unconfirmed, not new. A clean removal is fixed.
#[test]
fn a_declaration_lost_with_its_manifest_proof_is_unconfirmed() {
    let direct = declaring(WORKSPACE, "[dependencies]\naxum = \"0.7\"\n");
    let inherited = declaring(WORKSPACE, "[dependencies]\naxum = { workspace = true }\n");
    let cases = [
        (
            &direct,
            declaring(WORKSPACE, "[dependencies]\naxum = \"0.7\"\nbroken = = 1\n"),
        ),
        (
            &inherited,
            declaring(
                &format!("{WORKSPACE}broken = = 1\n"),
                "[dependencies]\naxum = { workspace = true }\n",
            ),
        ),
    ];
    for (proved, unproved) in cases {
        let answer = diff_of(proved, &unproved);
        assert_eq!(answer["counts"]["fixed"], 0, "{answer}");
        assert_eq!(answer["counts"]["unconfirmed"], 1, "{answer}");
        let change = &answer["unconfirmed"][0];
        assert_eq!(change["rule"], DECLARATIONS);
        assert_eq!(change["source"]["path"], LIB);
        assert_eq!(change["direction"], "disappeared");
        assert_eq!(change["reasons"], json!(["unknown"]));
        let answer = diff_of(&unproved, proved);
        assert_eq!(answer["counts"]["new"], 0, "{answer}");
        assert_eq!(
            answer["unconfirmed"][0]["direction"], "appeared",
            "{answer}"
        );
        assert_eq!(answer["unconfirmed"][0]["reasons"], json!(["unknown"]));
    }
    // The control: the entry is removed from a manifest that still proves its member.
    let removed = declaring(WORKSPACE, "[dependencies]\nserde = \"1\"\n");
    let answer = diff_of(&direct, &removed);
    assert_eq!(answer["counts"]["fixed"], 1, "{answer}");
    assert_eq!(answer["counts"]["unconfirmed"], 0, "{answer}");
}

/// A library root outside its member's directory (`[lib] path = "../shared/lib.rs"`) still
/// needs its member's manifest: a declaration lost or regained with that manifest's proof is
/// unconfirmed in both directions, and a clean removal is fixed.
#[test]
fn a_crate_root_outside_its_member_directory_still_needs_its_manifest() {
    let shared = "crates/shared/lib.rs";
    let declaring = |tables: &str| {
        let manifest = member(
            "app",
            &format!("[lib]\npath = \"../shared/lib.rs\"\n{tables}"),
        );
        snapshot(&[
            ("Cargo.toml", WORKSPACE),
            ("crates/app/Cargo.toml", manifest.as_str()),
            (shared, "pub fn run() {}\n"),
        ])
    };
    let proved = declaring("[dependencies]\naxum = \"0.7\"\n");
    assert_eq!(
        rows(&check(DENY, &proved), "instances", DECLARATIONS),
        [(shared.to_owned(), "axum".to_owned(), "deviates".to_owned())]
    );
    let unproved = declaring("[dependencies]\naxum = \"0.7\"\nbroken = = 1\n");
    let answer = diff_of(&proved, &unproved);
    assert_eq!(answer["counts"]["fixed"], 0, "{answer}");
    assert_eq!(
        answer["unconfirmed"][0]["source"]["path"], shared,
        "{answer}"
    );
    assert_eq!(answer["unconfirmed"][0]["direction"], "disappeared");
    assert_eq!(answer["unconfirmed"][0]["reasons"], json!(["unknown"]));
    let answer = diff_of(&unproved, &proved);
    assert_eq!(answer["counts"]["new"], 0, "{answer}");
    assert_eq!(
        answer["unconfirmed"][0]["direction"], "appeared",
        "{answer}"
    );
    let removed = declaring("[dependencies]\nserde = \"1\"\n");
    let answer = diff_of(&proved, &removed);
    assert_eq!(answer["counts"]["fixed"], 1, "{answer}");
    assert_eq!(answer["counts"]["unconfirmed"], 0, "{answer}");
}

/// A manifest the pair does not need, another member's, leaves its change confirmed.
#[test]
fn an_unrelated_unproved_manifest_leaves_a_declaration_change_confirmed() {
    let other = member("other", "[dependencies]\nserde = \"1\"\n");
    let broken = format!("{other}broken = = 1\n");
    let app = member("app", "[dependencies]\naxum = \"0.7\"\n");
    let files = |app: &str, other: &str| {
        snapshot(&[
            ("Cargo.toml", WORKSPACE),
            ("crates/app/Cargo.toml", app),
            (LIB, "pub fn run() {}\n"),
            ("crates/other/Cargo.toml", other),
            ("crates/other/src/lib.rs", "pub fn run() {}\n"),
        ])
    };
    let base = files(&app, &other);
    let head = files(&member("app", ""), &broken);
    let answer = diff_of(&base, &head);
    assert_eq!(answer["counts"]["fixed"], 1, "{answer}");
    assert_eq!(answer["counts"]["unconfirmed"], 0, "{answer}");
}

/// A synthetic check of `members` members each declaring axum, or none, with the given
/// unproved manifests.
fn shared_package_check(members: usize, declared: bool, unproved: &[String]) -> Value {
    let axum = json!({"kind":"externalPackage","sourceSetId":"s","language":"rust",
        "package":"axum","standardLibrary":false});
    let instances: Vec<Value> = (0..members)
        .filter(|_| declared)
        .map(|n| {
            json!({"rule":DECLARATIONS,"target":{"sourceSetId":"s","language":"rust",
                "path":format!("crates/m{n}/src/lib.rs"),"sid":format!("sid:v1:{n:032x}")},
                "destination":axum,"sourceLayer":null,"destinationLayer":null,"status":"deviates",
                "excepted":false,"exceptionReason":null,"constraints":[],"evidence":[],
                "unresolved":[],"referenceCount":0})
        })
        .collect();
    let packages = if declared {
        json!([{"identity":axum,"ecosystem":"cargo","evidence":(0..members).map(|n| json!({
            "kind":"manifest","sourceSetId":"s","path":format!("crates/m{n}/Cargo.toml"),
            "section":"dependencies","key":"axum"})).collect::<Vec<_>>()}])
    } else {
        json!([])
    };
    json!({"rulesVersion":"rules:v2","indexGeneration":"123e4567-e89b-42d3-a456-426614174000",
        "indexRevision":if declared { 1 } else { 2 },
        "rulesFile":{"path":".trellis/rules.toml","source":"checkout-config","contentHash":"0".repeat(64)},
        "instances":instances,"testOnly":[],"partialFiles":[],"externalPackages":packages,
        UNPROVED_MANIFESTS:unproved.iter().map(|path| json!({"sourceSetId":"s","path":path})).collect::<Vec<_>>()})
}

/// The prerequisite check runs once a package, not once a pair: a clean removal of a package
/// shared by N members reads no manifest, and a dirty one (N unrelated unproved manifests)
/// visits N paths, at 16, 32 and 64 members.
#[test]
fn the_prerequisite_check_is_linear_in_members_sharing_a_package() {
    let standing = BTreeMap::new();
    for members in [16, 32, 64] {
        let base = shared_package_check(members, true, &[]);
        let unrelated: Vec<String> = (0..members)
            .map(|n| format!("tools/t{n}/Cargo.toml"))
            .collect();
        for (unproved, visits) in [(vec![], 0), (unrelated, members)] {
            let head = shared_package_check(members, false, &unproved);
            super::diff::PREREQUISITE_VISITS.with(|v| v.set(0));
            let side = |check| DiffSide {
                check,
                standing: &standing,
                workspace: None,
                guards: None,
                explain: true,
            };
            let answer = diff(side(&base), side(&head), &mut || Ok(())).unwrap();
            assert_eq!(answer["counts"]["fixed"], members, "{answer}");
            assert_eq!(
                super::diff::PREREQUISITE_VISITS.with(|v| v.get()),
                visits,
                "{members} members, {} unproved",
                unproved.len()
            );
        }
    }
}
