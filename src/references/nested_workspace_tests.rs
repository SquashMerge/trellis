//! #1569, slice 1: nested Cargo workspace roots. Each fixture is described as one list of
//! lines: the workspace model (crate roots, edition proofs, member bindings, the packages each
//! root binds, #1271 path sites, #1269 members and unproved manifests) and the projection
//! (edges, external packages and unknown sites with their reasons).
//!
//! The fixtures were added with the results the base commit gives, before the change. The
//! change may only add proofs under a proved nested root, or change the unknown reason under
//! a refused one.
use super::parallel_tests::snapshot_of;
use super::*;
use crate::architecture_inputs::ManifestInput;

/// The admitted snapshot of `files`, its `Cargo.toml` files captured as manifests.
fn snapshot(files: &[(&str, &str)]) -> Snapshot {
    let mut snapshot = snapshot_of(files);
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

/// The extern prelude names whose package binding each crate root is asked for.
const NAMES: [&str; 3] = ["serde", "util", "outer"];

/// Everything the fixture proves, one line each, sorted within each kind.
fn describe(files: &[(&str, &str)]) -> Vec<String> {
    let snapshot = snapshot(files);
    let source_set = snapshot.documents[0].key.source_set_id.clone();
    let mut work = work::Work::new(10_000_000);
    let mut check = || Ok(());
    let workspace =
        cargo_workspace::Workspace::new(&snapshot.manifests, &mut work, &mut check).unwrap();
    let packages =
        external::RustPackages::new(&snapshot.manifests, &workspace, &mut work, &mut check)
            .unwrap();
    let mut sources: Vec<&str> = snapshot
        .documents
        .iter()
        .filter(|doc| doc.key.language == "rust")
        .map(|doc| doc.key.path.as_str())
        .collect();
    sources.sort_unstable();
    let mut lines = Vec::new();
    for path in &sources {
        let Some(root) = workspace.crate_root(&source_set, path) else {
            continue;
        };
        let externs: Vec<String> = workspace
            .externs(&source_set, root, |name| {
                packages.has_declared_binding(&source_set, path, name)
            })
            .into_iter()
            .map(|(name, library, _)| format!("{name}={}", library.unwrap_or("?")))
            .collect();
        let bound: Vec<String> = NAMES
            .iter()
            .filter_map(|name| {
                Some(match packages.binding(&source_set, path, name)? {
                    external::RustBinding::Package(package) => {
                        format!("{name}={}", package.identity.package)
                    }
                    external::RustBinding::Conflict => format!("{name}=conflict"),
                })
            })
            .collect();
        lines.push(format!(
            "root {path} {} uniform={} externs=[{}] packages=[{}]",
            if root.library { "lib" } else { "bin" },
            workspace.uniform_paths(&source_set, path),
            externs.join(","),
            bound.join(","),
        ));
    }
    let indexed = |_: &str, path: &str| sources.contains(&path);
    let sites = workspace
        .path_dependencies(&snapshot.manifests, indexed, &mut work, &mut check)
        .unwrap();
    for ((_, root), dependencies) in &sites {
        for dependency in dependencies {
            lines.push(format!(
                "site {root} {}{} -> {}",
                dependency.key,
                if dependency.test { " (test)" } else { "" },
                dependency
                    .library
                    .as_deref()
                    .unwrap_or_else(|reason| reason),
            ));
        }
    }
    let declarations =
        external::rust_declarations(&snapshot.manifests, &mut work, &mut check).unwrap();
    lines.push(format!(
        "members [{}]",
        declarations
            .members
            .iter()
            .cloned()
            .collect::<Vec<_>>()
            .join(",")
    ));
    for owner in &declarations.owners {
        for (package, test) in &owner.declarations {
            let mut evidence: Vec<String> = package
                .evidence
                .iter()
                .filter_map(|evidence| match evidence {
                    external::ExternalEvidence::Manifest { path, section, .. } => {
                        Some(format!("{path}#{section}"))
                    }
                    external::ExternalEvidence::StandardLibraryCatalog { .. } => None,
                })
                .collect();
            evidence.sort();
            lines.push(format!(
                "declares {} {}{} from [{}]",
                owner.roots.first().map_or("", String::as_str),
                package.identity.package,
                if *test { " (test)" } else { "" },
                evidence.join(","),
            ));
        }
    }
    for (_, path) in &declarations.unproved {
        lines.push(format!("unproved {path}"));
    }
    let data = project(&snapshot, &[], 20, &mut || Ok(())).unwrap().data;
    let mut projected = Vec::new();
    for role in ["production", "tests"] {
        for edge in data[role].as_array().unwrap() {
            let target = &edge["target"];
            let target = target["path"]
                .as_str()
                .map(str::to_owned)
                .or_else(|| Some(format!("package {}", target["package"].as_str()?)))
                .unwrap_or_else(|| target.to_string());
            let mut spellings: Vec<&str> = edge["sites"]
                .as_array()
                .unwrap()
                .iter()
                .map(|site| site["spelling"].as_str().unwrap())
                .collect();
            spellings.sort_unstable();
            projected.push(format!(
                "edge {} -> {target} [{}]{}",
                edge["source"]["path"].as_str().unwrap(),
                spellings.join(" | "),
                if role == "tests" { " (test)" } else { "" },
            ));
        }
    }
    for row in data["unresolved"].as_array().unwrap() {
        projected.push(format!(
            "unknown {} [{}] {}",
            row["source"]["path"].as_str().unwrap(),
            row["site"]["spelling"].as_str().unwrap(),
            row["reason"].as_str().unwrap(),
        ));
    }
    projected.sort();
    lines.extend(projected);
    lines
}

/// `actual` is exactly `expected`; a difference prints the actual lines ready to paste.
#[track_caller]
fn expect(actual: Vec<String>, expected: &[&str]) {
    if actual != expected {
        let pasted: String = actual.iter().map(|line| format!("{line:?},\n")).collect();
        panic!("the fixture gives:\n{pasted}");
    }
}

/// A package manifest of `name` and `edition` with `tables` after `[package]`.
fn package(name: &str, edition: &str, tables: &str) -> String {
    format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"{edition}\"\n{tables}")
}

/// The checkout's own package, with a library that has one module.
const OUTER_LIB: &str = "mod m;\nuse m::Y;\npub fn top() {}\n";
const OUTER_M: &str = "pub struct Y;\npub fn deep() { crate::top(); }\n";
/// A nested library: a module, a standard-library path and a declared registry package.
const INNER_LIB: &str =
    "mod a;\nuse a::X;\nuse std::fmt::Debug;\nuse serde::Serialize;\npub fn run() {}\n";
const INNER_A: &str = "pub struct X;\n";
const INNER_MAIN: &str = "fn main() { inner::run(); }\n";

// Slice 2 expectations; the preceding baseline commit pins slice 1.
const CROSS_WORKSPACE_BINDS: bool = true;

#[test]
fn declared_cross_workspace_directions_and_renames() {
    let outer = package(
        "outer",
        "2021",
        "[dependencies]\nservice = { path = \"inner\", package = \"inner\" }\n",
    );
    let inner = package(
        "inner",
        "2018",
        "[workspace]\n[dependencies]\nouter = { path = \"..\" }\npeer = { path = \"../peer\" }\n",
    );
    let peer = package("peer", "2024", "[workspace]\n");
    let lines = describe(&[
        ("Cargo.toml", &outer),
        (
            "src/lib.rs",
            "pub fn top() {} fn test() { service::work(); }\n",
        ),
        ("inner/Cargo.toml", &inner),
        (
            "inner/src/lib.rs",
            "pub fn work() { outer::top(); peer::work(); } pub(crate) fn hidden() {}\n",
        ),
        ("peer/Cargo.toml", &peer),
        ("peer/src/lib.rs", "pub fn work() {}\n"),
    ]);
    for (source, spelling, destination) in [
        ("src/lib.rs", "service::work", "inner/src/lib.rs"),
        ("inner/src/lib.rs", "outer::top", "src/lib.rs"),
        ("inner/src/lib.rs", "peer::work", "peer/src/lib.rs"),
    ] {
        if CROSS_WORKSPACE_BINDS {
            assert!(
                lines.iter().any(|line| line
                    .starts_with(&format!("edge {source} -> {destination} "))
                    && line.contains(spelling)),
                "{lines:#?}"
            );
        } else {
            assert!(
                lines.contains(&format!(
                    "unknown {source} [{spelling}] rust_export_name_set_unknown"
                )),
                "{lines:#?}"
            );
        }
    }
}

#[test]
fn new_cross_workspace_names_are_grouped_by_crate_name() {
    let a = package("dep-a", "2021", "[workspace]\n[lib]\nname = \"clash\"\n");
    let b = package("dep-b", "2021", "[workspace]\n[lib]\nname = \"clash\"\n");
    let entries = ["dep-a = { path = \"a\" }\n", "dep-b = { path = \"b\" }\n"];
    let mut previous = None;
    for order in [[0, 1], [1, 0]] {
        let outer = package(
            "outer",
            "2021",
            &format!("[dependencies]\n{}{}", entries[order[0]], entries[order[1]]),
        );
        let lines = describe(&[
            ("Cargo.toml", &outer),
            (
                "src/lib.rs",
                "mod local; fn run() { clash::work(); local::work(); }\n",
            ),
            ("src/local.rs", "pub fn work() {}\n"),
            ("a/Cargo.toml", &a),
            ("a/src/lib.rs", "pub fn work() {}\n"),
            ("b/Cargo.toml", &b),
            ("b/src/lib.rs", "pub fn work() {}\n"),
        ]);
        let reason = if CROSS_WORKSPACE_BINDS {
            "rust_dependency_conflict"
        } else {
            "rust_export_name_set_unknown"
        };
        assert!(
            lines.contains(&format!("unknown src/lib.rs [clash::work] {reason}")),
            "{lines:#?}"
        );
        assert!(
            lines
                .iter()
                .any(|line| line == "edge src/lib.rs -> src/local.rs [local::work]")
        );
        // #1271 still emits a structural edge for each manifest entry. Neither
        // edge may include a code reference through the conflicting extern name.
        let target_edges: Vec<_> = lines
            .iter()
            .map(String::as_str)
            .filter(|line| {
                line.starts_with("edge src/lib.rs -> a/src/lib.rs ")
                    || line.starts_with("edge src/lib.rs -> b/src/lib.rs ")
            })
            .collect();
        assert_eq!(
            target_edges,
            [
                "edge src/lib.rs -> a/src/lib.rs [dep-a]",
                "edge src/lib.rs -> b/src/lib.rs [dep-b]",
            ],
            "{lines:#?}"
        );
        if let Some(previous) = previous {
            assert_eq!(lines, previous);
        }
        previous = Some(lines);
    }
}

#[test]
fn declared_external_name_survives_cross_workspace_candidates() {
    let a = package("local-a", "2021", "[workspace]\n[lib]\nname = \"serde\"\n");
    let b = package("local-b", "2021", "[workspace]\n[lib]\nname = \"serde\"\n");
    for external in [
        "serde = \"1\"",
        "serde = { git = \"https://example.com/serde\" }",
    ] {
        for second in ["", "local-b = { path = \"b\" }\n"] {
            let outer = package(
                "outer",
                "2021",
                &format!("[dependencies]\n{external}\nlocal-a = {{ path = \"a\" }}\n{second}"),
            );
            let lines = describe(&[
                ("Cargo.toml", &outer),
                ("src/lib.rs", "use serde::Serialize;\n"),
                ("a/Cargo.toml", &a),
                ("a/src/lib.rs", "pub trait Serialize {}\n"),
                ("b/Cargo.toml", &b),
                ("b/src/lib.rs", "pub trait Serialize {}\n"),
            ]);
            for expected in [
                "root src/lib.rs lib uniform=true externs=[] packages=[serde=serde]",
                "edge src/lib.rs -> package serde [serde::Serialize]",
                "edge src/lib.rs -> a/src/lib.rs [local-a]",
            ] {
                assert!(lines.iter().any(|line| line == expected), "{lines:#?}");
            }
            assert_eq!(
                lines
                    .iter()
                    .any(|line| line == "edge src/lib.rs -> b/src/lib.rs [local-b]"),
                !second.is_empty(),
                "{lines:#?}"
            );
            assert!(
                !lines
                    .iter()
                    .any(|line| line.starts_with("unknown src/lib.rs [serde::Serialize]")),
                "{lines:#?}"
            );
        }
    }
}

#[test]
fn same_key_cross_workspace_path_preserves_registry_binding_and_declaration_site() {
    let a = package("local-a", "2021", "[workspace]\n");
    for table in ["dev-dependencies", "target.'cfg(unix)'.dev-dependencies"] {
        let outer = package(
            "outer",
            "2021",
            &format!(
                "[dependencies]\nserde = \"1\"\n[{table}]\nserde = {{ path = \"a\", package = \"local-a\" }}\n"
            ),
        );
        let lines = describe(&[
            ("Cargo.toml", &outer),
            ("src/lib.rs", "use serde::Serialize;\n"),
            ("a/Cargo.toml", &a),
            ("a/src/lib.rs", "pub trait Serialize {}\n"),
        ]);
        for expected in [
            "root src/lib.rs lib uniform=true externs=[] packages=[serde=serde]",
            "edge src/lib.rs -> package serde [serde::Serialize]",
            "site src/lib.rs serde (test) -> a/src/lib.rs",
            "edge src/lib.rs -> a/src/lib.rs [serde] (test)",
        ] {
            assert!(lines.iter().any(|line| line == expected), "{lines:#?}");
        }
        assert!(
            !lines
                .iter()
                .any(|line| line.starts_with("unknown src/lib.rs [serde::Serialize]")),
            "{lines:#?}"
        );
    }
}

#[test]
fn elected_cross_workspace_names_shadow_only_their_implicit_stdlib_bindings() {
    for (name, item) in [("core", "fmt::Debug"), ("alloc", "vec::Vec")] {
        let nested = package(name, "2021", "[workspace]\n");
        let declarations = format!("[dependencies]\n{name} = {{ path = \"nested\" }}\n");
        let outer = package("outer", "2021", &declarations);
        let source = format!(
            "use {name}::{item}; use std::fmt::Display; fn run() {{ {name}::workspace_marker(); }}\n"
        );
        let library = "pub mod fmt { pub trait Debug {} } pub mod vec { pub struct Vec; } pub fn workspace_marker() {}\n";
        let lines = describe(&[
            ("Cargo.toml", &outer),
            ("src/lib.rs", &source),
            ("nested/Cargo.toml", &nested),
            ("nested/src/lib.rs", library),
        ]);
        for expected in [
            format!("site src/lib.rs {name} -> nested/src/lib.rs"),
            format!(
                "edge src/lib.rs -> nested/src/lib.rs [{name} | {name}::{item} | {name}::workspace_marker]"
            ),
            "edge src/lib.rs -> package std [std::fmt::Display]".to_owned(),
        ] {
            assert!(lines.contains(&expected), "{lines:#?}");
        }
        assert!(
            !lines
                .iter()
                .any(|line| line.starts_with(&format!("edge src/lib.rs -> package {name} "))),
            "{lines:#?}"
        );
    }

    let outer = package("outer", "2021", "");
    let lines = describe(&[
        ("Cargo.toml", &outer),
        (
            "src/lib.rs",
            "use alloc::vec::Vec; use core::fmt::Debug; use std::fmt::Display;\n",
        ),
    ]);
    for expected in [
        "edge src/lib.rs -> package alloc [alloc::vec::Vec]",
        "edge src/lib.rs -> package core [core::fmt::Debug]",
        "edge src/lib.rs -> package std [std::fmt::Display]",
    ] {
        assert!(lines.iter().any(|line| line == expected), "{lines:#?}");
    }
}

#[test]
fn preexisting_package_conflict_is_not_replaced_by_a_cross_workspace_path() {
    let a = package("local-a", "2021", "[workspace]\n");
    let outer = package(
        "outer",
        "2021",
        concat!(
            "[dependencies]\nserde = \"1\"\n",
            "[dev-dependencies]\nserde = { version = \"1\", package = \"other-serde\" }\n",
            "[target.'cfg(unix)'.dependencies]\nserde = { path = \"a\", package = \"local-a\" }\n",
        ),
    );
    let lines = describe(&[
        ("Cargo.toml", &outer),
        ("src/lib.rs", "use serde::Serialize;\n"),
        ("a/Cargo.toml", &a),
        ("a/src/lib.rs", "pub trait Serialize {}\n"),
    ]);
    for expected in [
        "root src/lib.rs lib uniform=true externs=[] packages=[serde=conflict]",
        "unknown src/lib.rs [serde::Serialize] rust_dependency_conflict",
        "edge src/lib.rs -> a/src/lib.rs [serde]",
    ] {
        assert!(lines.iter().any(|line| line == expected), "{lines:#?}");
    }
}

#[test]
fn existing_member_name_survives_a_new_nested_candidate() {
    let outer = package(
        "outer",
        "2021",
        "[workspace]\nmembers = [\"a\"]\n[dependencies]\ndep-a = { path = \"a\" }\ndep-b = { path = \"b\" }\n",
    );
    let a = package("dep-a", "2021", "[lib]\nname = \"clash\"\n");
    let b = package("dep-b", "2021", "[workspace]\n[lib]\nname = \"clash\"\n");
    let lines = describe(&[
        ("Cargo.toml", &outer),
        ("src/lib.rs", "fn run() { clash::own(); }\n"),
        ("a/Cargo.toml", &a),
        ("a/src/lib.rs", "pub fn own() {}\n"),
        ("b/Cargo.toml", &b),
        ("b/src/lib.rs", "pub fn other() {}\n"),
    ]);
    assert!(
        lines
            .iter()
            .any(|line| line == "edge src/lib.rs -> a/src/lib.rs [clash::own | dep-a]"),
        "{lines:#?}"
    );
}

#[test]
fn repeated_cross_workspace_target_and_binary_own_library() {
    let inner = package("service", "2021", "[workspace]\n");
    let outer = package(
        "outer",
        "2021",
        "[dependencies]\nservice = { path = \"inner\" }\n[target.'cfg(unix)'.dev-dependencies]\nservice = { path = \"inner\" }\n",
    );
    let lines = describe(&[
        ("Cargo.toml", &outer),
        ("src/lib.rs", "fn run() { service::work(); }\n"),
        ("inner/Cargo.toml", &inner),
        ("inner/src/lib.rs", "pub fn work() {}\n"),
    ]);
    assert_eq!(
        lines
            .iter()
            .any(|line| line.starts_with("unknown src/lib.rs [service::work]")),
        !CROSS_WORKSPACE_BINDS,
        "{lines:#?}"
    );
    assert_eq!(
        lines
            .iter()
            .filter(|line| line.starts_with("root src/lib.rs ")
                && line.contains("externs=[service=inner/src/lib.rs]"))
            .count(),
        1,
        "{lines:#?}"
    );
    assert_eq!(
        lines
            .iter()
            .filter(
                |line| line.starts_with("edge src/lib.rs -> inner/src/lib.rs ")
                    && line.contains("service::work")
            )
            .count(),
        1,
        "{lines:#?}"
    );
    let outer = package(
        "service",
        "2021",
        "[dependencies]\nservice = { path = \"inner\" }\n",
    );
    let lines = describe(&[
        ("Cargo.toml", &outer),
        ("src/lib.rs", "pub fn own() {}\n"),
        ("src/main.rs", "fn main() { service::own(); }\n"),
        ("inner/Cargo.toml", &inner),
        ("inner/src/lib.rs", "pub fn work() {}\n"),
    ]);
    // Slice 1's placeholder suppresses the own-library binding; slice 2 must not.
    assert_eq!(
        lines
            .iter()
            .any(|line| line == "edge src/main.rs -> src/lib.rs [service::own]"),
        CROSS_WORKSPACE_BINDS,
        "{lines:#?}"
    );
}

#[test]
fn cross_workspace_unproved_targets_and_absent_declarations_stay_unknown() {
    let outer = package(
        "outer",
        "2021",
        "[dependencies]\nmissing = { path = \"missing\" }\nbroken = { path = \"broken\" }\nloose = { path = \"loose\" }\nshared = { path = \"shared\" }\nrefused = { path = \"refused\" }\n",
    );
    let loose = package("loose", "2021", "");
    let shared = package("shared", "2021", "[workspace]\n");
    let claimant = package(
        "claimant",
        "2021",
        "[[test]]\nname = \"shared\"\npath = \"../shared/src/lib.rs\"\n",
    );
    let refused = package("refused", "2021", "[workspace]\nmembers = [\"../loose\"]\n");
    let undeclared = package("undeclared", "2021", "[workspace]\n");
    let lines = describe(&[
        ("Cargo.toml", &outer),
        (
            "src/lib.rs",
            "fn run() { missing::work(); broken::work(); loose::work(); shared::work(); refused::work(); undeclared::work(); }\n",
        ),
        ("missing/src/lib.rs", "pub fn work() {}\n"),
        ("broken/Cargo.toml", "[package"),
        ("broken/src/lib.rs", "pub fn work() {}\n"),
        ("loose/Cargo.toml", &loose),
        ("loose/src/lib.rs", "pub fn work() {}\n"),
        ("shared/Cargo.toml", &shared),
        ("shared/src/lib.rs", "pub fn work() {}\n"),
        ("claimant/Cargo.toml", &claimant),
        ("refused/Cargo.toml", &refused),
        ("refused/src/lib.rs", "pub fn work() {}\n"),
        ("undeclared/Cargo.toml", &undeclared),
        ("undeclared/src/lib.rs", "pub fn work() {}\n"),
    ]);
    for name in [
        "missing",
        "broken",
        "loose",
        "shared",
        "refused",
        "undeclared",
    ] {
        assert!(
            lines.contains(&format!(
                "unknown src/lib.rs [{name}::work] rust_export_name_set_unknown"
            )),
            "{lines:#?}"
        );
    }
    assert!(
        !lines
            .iter()
            .any(|line| line.starts_with("edge src/lib.rs -> package "))
    );
    assert!(lines.contains(&"site src/lib.rs missing -> rust_path_uncaptured".to_owned()));
    assert!(lines.contains(&"site src/lib.rs broken -> rust_path_uncaptured".to_owned()));
    for name in ["loose", "shared", "refused"] {
        assert!(lines.contains(&format!("site src/lib.rs {name} -> {name}/src/lib.rs")));
    }
}

#[test]
fn cross_workspace_inheritance_uses_declaring_root_and_only_public_items() {
    let root = "[workspace]\n[workspace.dependencies]\nservice = { path = \"wrong\" }\n";
    let inner = "[workspace]\nmembers = [\"app\"]\n[workspace.dependencies]\nservice = { path = \"../peer\", package = \"peer\" }\n";
    let app = package(
        "app",
        "2018",
        "[dev-dependencies]\nservice = { workspace = true }\n[target.'cfg(any())'.dependencies]\nbuild_only = { path = \"../../peer\", package = \"peer\" }\n[build-dependencies]\nno_bind = { path = \"../../peer\", package = \"peer\" }\n",
    );
    let peer = package("peer", "2021", "[workspace]\n");
    let lines = describe(&[
        ("Cargo.toml", root),
        ("src/lib.rs", ""),
        ("inner/Cargo.toml", inner),
        ("inner/app/Cargo.toml", &app),
        (
            "inner/app/src/lib.rs",
            "fn run() { service::work(); service::hidden(); build_only::work(); no_bind::work(); }\n",
        ),
        ("peer/Cargo.toml", &peer),
        (
            "peer/src/lib.rs",
            "pub fn work() {} pub(crate) fn hidden() {}\n",
        ),
    ]);
    assert!(
        lines.contains(&"site inner/app/src/lib.rs service (test) -> peer/src/lib.rs".to_owned())
    );
    assert_eq!(
        lines
            .iter()
            .any(|line| line.starts_with("unknown inner/app/src/lib.rs [service::work]")),
        !CROSS_WORKSPACE_BINDS,
        "{lines:#?}"
    );
    assert_eq!(
        lines
            .iter()
            .any(|line| line.starts_with("unknown inner/app/src/lib.rs [build_only::work]")),
        !CROSS_WORKSPACE_BINDS,
        "{lines:#?}"
    );
    for spelling in ["service::hidden", "no_bind::work"] {
        assert!(
            lines.iter().any(|line| line.starts_with(&format!(
                "unknown inner/app/src/lib.rs [{spelling}]"
            ))),
            "{lines:#?}"
        );
    }
}

#[test]
fn cross_workspace_package_identity_must_match_the_target_manifest() {
    let outer = package(
        "outer",
        "2021",
        "[dependencies]\nwrong = { path = \"inner\" }\nalias = { path = \"inner\", package = \"wrong\" }\n",
    );
    let inner = package("inner", "2021", "[workspace]\n");
    let lines = describe(&[
        ("Cargo.toml", &outer),
        ("src/lib.rs", "fn run() { wrong::work(); alias::work(); }\n"),
        ("inner/Cargo.toml", &inner),
        ("inner/src/lib.rs", "pub fn work() {}\n"),
    ]);
    for spelling in ["wrong::work", "alias::work"] {
        assert!(
            lines.contains(&format!(
                "unknown src/lib.rs [{spelling}] rust_export_name_set_unknown"
            )),
            "{lines:#?}"
        );
    }
}

// ---------------------------------------------------------------------------------------
// Proof: a disjoint nested root.
// ---------------------------------------------------------------------------------------

/// A nested manifest with `[package]` and `[workspace]` beside the checkout's package. A
/// nested package with no `[workspace]` table that no root claims stays unproved.
#[test]
fn a_nested_root_with_a_package_beside_the_checkout_package() {
    let outer = package("outer", "2021", "");
    let inner = package(
        "inner",
        "2021",
        "[workspace]\n[dependencies]\nserde = \"1\"\n",
    );
    let loose = package("loose", "2021", "");
    expect(
        describe(&[
            ("Cargo.toml", &outer),
            ("src/lib.rs", OUTER_LIB),
            ("src/m.rs", OUTER_M),
            ("inner/Cargo.toml", &inner),
            ("inner/src/lib.rs", INNER_LIB),
            ("inner/src/a.rs", INNER_A),
            ("inner/src/main.rs", INNER_MAIN),
            ("loose/Cargo.toml", &loose),
            ("loose/src/lib.rs", "use std::fmt::Debug;\n"),
        ]),
        &[
            "root inner/src/lib.rs lib uniform=true externs=[] packages=[serde=serde]",
            "root inner/src/main.rs bin uniform=true externs=[inner=inner/src/lib.rs] packages=[serde=serde]",
            "root src/lib.rs lib uniform=true externs=[] packages=[]",
            "members [inner,outer]",
            "declares inner/src/lib.rs serde from [inner/Cargo.toml#dependencies]",
            "edge inner/src/lib.rs -> inner/src/a.rs [a::X]",
            "edge inner/src/lib.rs -> package serde [serde::Serialize]",
            "edge inner/src/lib.rs -> package std [std::fmt::Debug]",
            "edge inner/src/main.rs -> inner/src/lib.rs [inner::run]",
            "edge src/lib.rs -> src/m.rs [m::Y]",
            "edge src/m.rs -> src/lib.rs [crate::top]",
            "unknown loose/src/lib.rs [std::fmt::Debug] rust_module_ownership_unproved",
        ],
    );
}

/// The same nested root in a checkout with no top-level `Cargo.toml`. The checkout's
/// `src/lib.rs` is a crate root by convention, with no manifest at all.
#[test]
fn a_nested_root_in_a_checkout_with_no_top_level_manifest() {
    let inner = package(
        "inner",
        "2021",
        "[workspace]\n[dependencies]\nserde = \"1\"\n",
    );
    expect(
        describe(&[
            ("src/lib.rs", OUTER_LIB),
            ("src/m.rs", OUTER_M),
            ("inner/Cargo.toml", &inner),
            ("inner/src/lib.rs", INNER_LIB),
            ("inner/src/a.rs", INNER_A),
            ("inner/src/main.rs", INNER_MAIN),
        ]),
        &[
            "root inner/src/lib.rs lib uniform=true externs=[] packages=[serde=serde]",
            "root inner/src/main.rs bin uniform=true externs=[inner=inner/src/lib.rs] packages=[serde=serde]",
            "members [inner]",
            "declares inner/src/lib.rs serde from [inner/Cargo.toml#dependencies]",
            "edge inner/src/lib.rs -> inner/src/a.rs [a::X]",
            "edge inner/src/lib.rs -> package serde [serde::Serialize]",
            "edge inner/src/lib.rs -> package std [std::fmt::Debug]",
            "edge inner/src/main.rs -> inner/src/lib.rs [inner::run]",
            "edge src/lib.rs -> src/m.rs [m::Y]",
            "edge src/m.rs -> src/lib.rs [crate::top]",
        ],
    );
}

/// A nested virtual root proves its members, a member-to-member path dependency resolves,
/// and everything inherited comes from the nested root: the edition (2018, where the
/// checkout's root says 2015), a registry entry (with both manifest rows) and a `path`
/// (`util`, which read from the checkout's directory names another captured crate).
#[test]
fn a_nested_virtual_root_and_what_its_members_inherit() {
    let root = "[workspace]\n[workspace.package]\nedition = \"2015\"\n[workspace.dependencies]\nutil = { path = \"util\" }\n";
    let nested = "[workspace]\nmembers = [\"crates/*\", \"util\"]\nexclude = [\"crates/skip\"]\n[workspace.package]\nedition = \"2018\"\n[workspace.dependencies]\nutil = { path = \"util\" }\nserde = \"1\"\n";
    let app = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition.workspace = true\n[dependencies]\nutil = { workspace = true }\nserde = { workspace = true }\ncore-lib = { path = \"../core\" }\n[dev-dependencies]\nutil = { path = \"../../util\" }\n";
    let core = "[package]\nname = \"core-lib\"\nversion = \"0.1.0\"\nedition.workspace = true\n";
    let util = package("util", "2021", "");
    let skip = package("skip", "2021", "");
    expect(
        describe(&[
            ("Cargo.toml", root),
            ("util/Cargo.toml", &util),
            ("util/src/lib.rs", "pub struct Wrong;\n"),
            ("ws/Cargo.toml", nested),
            ("ws/crates/app/Cargo.toml", app),
            (
                "ws/crates/app/src/lib.rs",
                "mod parse;\npub use parse::parse;\nuse util::U;\nuse core_lib::C;\nuse serde::Serialize;\n",
            ),
            ("ws/crates/app/src/parse.rs", "pub fn parse() {}\n"),
            ("ws/crates/core/Cargo.toml", core),
            ("ws/crates/core/src/lib.rs", "pub struct C;\n"),
            ("ws/crates/skip/Cargo.toml", &skip),
            ("ws/crates/skip/src/lib.rs", "use std::fmt::Debug;\n"),
            ("ws/util/Cargo.toml", &util),
            ("ws/util/src/lib.rs", "pub struct U;\n"),
        ]),
        &[
            "root ws/crates/app/src/lib.rs lib uniform=true externs=[core_lib=ws/crates/core/src/lib.rs,serde=?,util=ws/util/src/lib.rs] packages=[serde=serde]",
            "root ws/crates/core/src/lib.rs lib uniform=true externs=[] packages=[]",
            "root ws/util/src/lib.rs lib uniform=true externs=[] packages=[]",
            "site ws/crates/app/src/lib.rs core-lib -> ws/crates/core/src/lib.rs",
            "site ws/crates/app/src/lib.rs util -> ws/util/src/lib.rs",
            "site ws/crates/app/src/lib.rs util (test) -> ws/util/src/lib.rs",
            "members [app,core-lib,util]",
            "declares ws/crates/app/src/lib.rs serde from [ws/Cargo.toml#workspace.dependencies,ws/crates/app/Cargo.toml#dependencies]",
            "edge ws/crates/app/src/lib.rs -> package serde [serde::Serialize]",
            "edge ws/crates/app/src/lib.rs -> ws/crates/app/src/parse.rs [parse::parse]",
            "edge ws/crates/app/src/lib.rs -> ws/crates/core/src/lib.rs [core-lib | core_lib::C]",
            "edge ws/crates/app/src/lib.rs -> ws/util/src/lib.rs [util | util::U]",
            "edge ws/crates/app/src/lib.rs -> ws/util/src/lib.rs [util] (test)",
            "unknown ws/crates/skip/src/lib.rs [std::fmt::Debug] rust_module_ownership_unproved",
        ],
    );
}

/// Disjoint and proved: the outer root lists `inner/member`, and the inner root lists
/// nothing, or excludes that member. The inner root's own package is proved, and the member
/// is the outer root's, with the outer edition.
#[test]
fn an_inner_root_that_does_not_claim_the_outer_roots_member() {
    let outer =
        "[workspace]\nmembers = [\"inner/member\"]\n[workspace.package]\nedition = \"2021\"\n";
    let member = "[package]\nname = \"member\"\nversion = \"0.1.0\"\nedition.workspace = true\n";
    for workspace in [
        "[workspace]\n[workspace.package]\nedition = \"2015\"\n",
        "[workspace]\nmembers = [\"*\"]\nexclude = [\"member\"]\n[workspace.package]\nedition = \"2015\"\n",
    ] {
        let inner = package("inner", "2021", workspace);
        expect(
            describe(&[
                ("Cargo.toml", outer),
                ("inner/Cargo.toml", &inner),
                ("inner/src/lib.rs", "mod a;\nuse a::X;\n"),
                ("inner/src/a.rs", INNER_A),
                ("inner/member/Cargo.toml", member),
                ("inner/member/src/lib.rs", "mod b;\npub use b::b;\n"),
                ("inner/member/src/b.rs", "pub fn b() {}\n"),
            ]),
            &[
                "root inner/member/src/lib.rs lib uniform=true externs=[] packages=[]",
                "root inner/src/lib.rs lib uniform=true externs=[] packages=[]",
                "members [inner,member]",
                "edge inner/member/src/lib.rs -> inner/member/src/b.rs [b::b]",
                "edge inner/src/lib.rs -> inner/src/a.rs [a::X]",
            ],
        );
    }
}

/// The set-wide guarantees are the existing ones. A library and a binary of one nested
/// package that name one file give no crate root. A retained non-member that names a proved
/// nested root's file as a target (the negative control) leaves it a crate root whose `mod`
/// paths resolve, with no package but `std`, no #1271 site and no edition proof.
#[test]
fn the_set_wide_guarantees_hold_for_a_nested_root() {
    let twice = package(
        "twice",
        "2021",
        "[workspace]\n[lib]\npath = \"src/main.rs\"\n",
    );
    let named = package(
        "named",
        "2021",
        "[workspace]\n[dependencies]\nserde = \"1\"\nouter = { path = \"..\" }\n",
    );
    let other = package(
        "other",
        "2021",
        "[[test]]\nname = \"t\"\npath = \"../named/src/lib.rs\"\n",
    );
    let outer = package("outer", "2021", "");
    expect(
        describe(&[
            ("Cargo.toml", &outer),
            ("src/lib.rs", "pub fn top() {}\n"),
            ("twice/Cargo.toml", &twice),
            ("twice/src/main.rs", "mod a;\nuse a::X;\nfn main() {}\n"),
            ("twice/src/a.rs", INNER_A),
            ("named/Cargo.toml", &named),
            ("named/src/lib.rs", INNER_LIB),
            ("named/src/a.rs", INNER_A),
            ("other/Cargo.toml", &other),
        ]),
        &[
            "root named/src/lib.rs lib uniform=false externs=[outer=src/lib.rs] packages=[]",
            "root src/lib.rs lib uniform=true externs=[] packages=[]",
            "members [named,outer,twice]",
            "declares named/src/main.rs serde from [named/Cargo.toml#dependencies]",
            "edge named/src/lib.rs -> named/src/a.rs [a::X]",
            "edge named/src/lib.rs -> package std [std::fmt::Debug]",
            "unknown named/src/lib.rs [serde::Serialize] rust_export_name_set_unknown",
            "unknown twice/src/main.rs [a::X] rust_module_ownership_unproved",
        ],
    );
}

/// Declared #1271 paths and dependency names both reach across proved workspaces.
/// A nested package depends on the outer package by `path`, direct and inherited,
/// the inherited entry in a build table: each is a
/// structural site to the outer library root, and `use outer::top` resolves there. The
/// outer package's `workspace = true` path into the nested package keeps the site the base
/// commit gives, read from the outer root's directory.
#[test]
fn path_sites_and_declared_names_reach_across_workspaces() {
    let outer = package(
        "outer",
        "2021",
        "[workspace]\n[workspace.dependencies]\ninner = { path = \"inner\" }\n[dependencies]\ninner = { workspace = true }\n",
    );
    let inner = package(
        "inner",
        "2021",
        "[workspace]\n[workspace.dependencies]\nouter-build = { path = \"..\", package = \"outer\" }\n[dependencies]\nouter = { path = \"..\" }\n[build-dependencies]\nouter-build = { workspace = true }\n",
    );
    expect(
        describe(&[
            ("Cargo.toml", &outer),
            ("src/lib.rs", "use inner::run;\npub fn top() {}\n"),
            ("inner/Cargo.toml", &inner),
            ("inner/src/lib.rs", "use outer::top;\npub fn run() {}\n"),
        ]),
        &[
            "root inner/src/lib.rs lib uniform=true externs=[outer=src/lib.rs] packages=[]",
            "root src/lib.rs lib uniform=true externs=[inner=inner/src/lib.rs] packages=[]",
            "site inner/src/lib.rs outer -> src/lib.rs",
            "site inner/src/lib.rs outer-build -> src/lib.rs",
            "site src/lib.rs inner -> inner/src/lib.rs",
            "members [inner,outer]",
            "edge inner/src/lib.rs -> src/lib.rs [outer | outer-build | outer::top]",
            "edge src/lib.rs -> inner/src/lib.rs [inner | inner::run]",
        ],
    );
}

/// The invariant: a proved nested root gives crate ownership only to files under its own
/// directory. A nested member reaches two outer files with `#[path]` and `include!`: each
/// is a #1271 site, and the outer files keep their owner and their edition proof.
#[test]
fn a_nested_root_owns_nothing_outside_its_directory() {
    let outer = package("outer", "2021", "");
    let inner = package("inner", "2021", "[workspace]\n");
    expect(
        describe(&[
            ("Cargo.toml", &outer),
            (
                "src/lib.rs",
                "mod x;\nmod y;\nmod parse;\npub use parse::parse;\npub fn top() {}\n",
            ),
            ("src/x.rs", "use crate::top;\npub fn x() { top(); }\n"),
            ("src/y.rs", "pub fn y() { crate::top(); }\n"),
            ("src/parse.rs", "pub fn parse() {}\n"),
            ("inner/Cargo.toml", &inner),
            (
                "inner/src/lib.rs",
                "#[path = \"../../src/x.rs\"]\nmod x;\ninclude!(\"../../src/y.rs\");\nmod a;\nuse a::X;\n",
            ),
            ("inner/src/a.rs", INNER_A),
        ]),
        &[
            "root inner/src/lib.rs lib uniform=true externs=[] packages=[]",
            "root src/lib.rs lib uniform=true externs=[] packages=[]",
            "members [inner,outer]",
            "edge inner/src/lib.rs -> inner/src/a.rs [a::X]",
            "edge inner/src/lib.rs -> src/x.rs [#[path = \"../../src/x.rs\"]]",
            "edge inner/src/lib.rs -> src/y.rs [include!(\"../../src/y.rs\")]",
            "edge src/lib.rs -> src/parse.rs [parse::parse]",
            "edge src/x.rs -> src/lib.rs [crate::top]",
            "edge src/y.rs -> src/lib.rs [crate::top]",
        ],
    );
}

/// #1269: a manifest a proved nested root lists that does not parse, and one that is no
/// proved package, are unproved manifests, as they are for the checkout's root.
#[test]
fn a_proved_nested_root_lists_its_unproved_manifests() {
    let nested = "[workspace]\nmembers = [\"good\", \"broken\", \"nameless\"]\n";
    let good = package("good", "2021", "[dependencies]\nserde = \"1\"\n");
    expect(
        describe(&[
            ("src/lib.rs", "pub fn top() {}\n"),
            ("ws/Cargo.toml", nested),
            ("ws/good/Cargo.toml", &good),
            ("ws/good/src/lib.rs", "use serde::Serialize;\n"),
            ("ws/broken/Cargo.toml", "[package"),
            ("ws/broken/src/lib.rs", "use std::fmt::Debug;\n"),
            ("ws/nameless/Cargo.toml", "[package]\nversion = \"0.1.0\"\n"),
            ("ws/nameless/src/lib.rs", "use std::fmt::Debug;\n"),
        ]),
        &[
            "root ws/good/src/lib.rs lib uniform=true externs=[] packages=[serde=serde]",
            "members [good]",
            "declares ws/good/src/lib.rs serde from [ws/good/Cargo.toml#dependencies]",
            "unproved ws/broken/Cargo.toml",
            "unproved ws/nameless/Cargo.toml",
            "edge ws/good/src/lib.rs -> package serde [serde::Serialize]",
            "unknown ws/broken/src/lib.rs [std::fmt::Debug] rust_module_ownership_unproved",
            "unknown ws/nameless/src/lib.rs [std::fmt::Debug] rust_module_ownership_unproved",
        ],
    );
}

// ---------------------------------------------------------------------------------------
// Not disjoint: the nested root is refused and every result is the base commit's, except
// the unknown reason of its own sites.
// ---------------------------------------------------------------------------------------

/// Claims: both roots claim `inner/member`. The outer root gives it edition 2015, where a
/// `[[bin]]` turns `src/main.rs` discovery off; the inner root says 2018.
#[test]
fn refused_when_both_roots_claim_a_member() {
    let outer =
        "[workspace]\nmembers = [\"inner/member\"]\n[workspace.package]\nedition = \"2015\"\n";
    let inner = package(
        "inner",
        "2021",
        "[workspace]\nmembers = [\"member\"]\n[workspace.package]\nedition = \"2018\"\n",
    );
    let member = "[package]\nname = \"member\"\nversion = \"0.1.0\"\nedition.workspace = true\n[[bin]]\nname = \"other\"\npath = \"src/bin/other.rs\"\n";
    expect(
        describe(&[
            ("Cargo.toml", outer),
            ("inner/Cargo.toml", &inner),
            ("inner/src/lib.rs", INNER_LIB),
            ("inner/src/a.rs", INNER_A),
            ("inner/member/Cargo.toml", member),
            ("inner/member/src/lib.rs", "mod b;\nuse b::b;\n"),
            ("inner/member/src/b.rs", "pub fn b() {}\n"),
            (
                "inner/member/src/main.rs",
                "fn main() { member::b::b(); }\n",
            ),
            ("inner/member/src/bin/other.rs", "fn main() {}\n"),
        ]),
        &[
            "root inner/member/src/lib.rs lib uniform=false externs=[] packages=[]",
            "members [member]",
            "unknown inner/member/src/lib.rs [b::b] rust_export_name_set_unknown",
            "unknown inner/member/src/main.rs [member::b::b] rust_nested_workspace_overlap",
            "unknown inner/src/lib.rs [a::X] rust_nested_workspace_overlap",
            "unknown inner/src/lib.rs [serde::Serialize] rust_nested_workspace_overlap",
            "unknown inner/src/lib.rs [std::fmt::Debug] rust_nested_workspace_overlap",
        ],
    );
}

/// Claims: the outer root lists the nested root's own package. It is the outer root's
/// member, as on the base commit.
#[test]
fn refused_when_the_outer_root_lists_the_nested_roots_own_package() {
    let outer = "[workspace]\nmembers = [\"inner\"]\n";
    let inner = package(
        "inner",
        "2021",
        "[workspace]\nmembers = [\"sub\"]\n[dependencies]\nserde = \"1\"\n",
    );
    let sub = package("sub", "2021", "");
    expect(
        describe(&[
            ("Cargo.toml", outer),
            ("inner/Cargo.toml", &inner),
            ("inner/src/lib.rs", INNER_LIB),
            ("inner/src/a.rs", INNER_A),
            ("inner/sub/Cargo.toml", &sub),
            ("inner/sub/src/lib.rs", "use std::fmt::Debug;\n"),
        ]),
        &[
            "root inner/src/lib.rs lib uniform=true externs=[] packages=[serde=serde]",
            "members [inner]",
            "declares inner/src/lib.rs serde from [inner/Cargo.toml#dependencies]",
            "edge inner/src/lib.rs -> inner/src/a.rs [a::X]",
            "edge inner/src/lib.rs -> package serde [serde::Serialize]",
            "edge inner/src/lib.rs -> package std [std::fmt::Debug]",
            "unknown inner/sub/src/lib.rs [std::fmt::Debug] rust_nested_workspace_overlap",
        ],
    );
}

/// Claims: the `clash` alias of the design review. `dep-a` and `inner/dep-b` both have
/// `[lib] name = "clash"`, and both roots claim the member that depends on both. `clash`
/// binds `dep-a`, as on the base commit.
#[test]
fn refused_when_a_twice_claimed_member_would_bind_one_name_twice() {
    let outer =
        "[workspace]\nmembers = [\"dep-a\", \"inner/member\"]\nexclude = [\"inner/dep-b\"]\n";
    let inner = "[workspace]\nmembers = [\"member\", \"dep-b\"]\n";
    let member = package(
        "member",
        "2021",
        "[dependencies]\ndep-a = { path = \"../../dep-a\" }\ndep-b = { path = \"../dep-b\" }\n",
    );
    let dep_a = package("dep-a", "2021", "[lib]\nname = \"clash\"\n");
    let dep_b = package("dep-b", "2021", "[lib]\nname = \"clash\"\n");
    expect(
        describe(&[
            ("Cargo.toml", outer),
            ("dep-a/Cargo.toml", &dep_a),
            ("dep-a/src/lib.rs", "pub struct A;\n"),
            ("inner/Cargo.toml", inner),
            ("inner/dep-b/Cargo.toml", &dep_b),
            (
                "inner/dep-b/src/lib.rs",
                "pub struct B;\nuse std::fmt::Debug;\n",
            ),
            ("inner/member/Cargo.toml", &member),
            ("inner/member/src/lib.rs", "use clash::A;\nuse dep_b::B;\n"),
        ]),
        &[
            "root dep-a/src/lib.rs lib uniform=true externs=[] packages=[]",
            "root inner/member/src/lib.rs lib uniform=true externs=[clash=dep-a/src/lib.rs,dep_b=?] packages=[]",
            "site inner/member/src/lib.rs dep-a -> dep-a/src/lib.rs",
            "site inner/member/src/lib.rs dep-b -> inner/dep-b/src/lib.rs",
            "members [dep-a,member]",
            "edge inner/member/src/lib.rs -> dep-a/src/lib.rs [clash::A | dep-a]",
            "edge inner/member/src/lib.rs -> inner/dep-b/src/lib.rs [dep-b]",
            "unknown inner/dep-b/src/lib.rs [std::fmt::Debug] rust_nested_workspace_overlap",
            "unknown inner/member/src/lib.rs [dep_b::B] rust_export_name_set_unknown",
        ],
    );
}

/// Claims: two nested roots claim one package, and neither is proved, for any of its
/// members.
#[test]
fn two_nested_roots_that_claim_one_package_are_both_refused() {
    let first = "[workspace]\nmembers = [\"own\", \"second/shared\"]\n";
    let second = "[workspace]\nmembers = [\"shared\", \"mine\"]\n";
    let own = package("own", "2021", "");
    let shared = package("shared", "2021", "");
    let mine = package("mine", "2021", "");
    expect(
        describe(&[
            ("src/lib.rs", "pub fn top() {}\n"),
            ("first/Cargo.toml", first),
            ("first/own/Cargo.toml", &own),
            ("first/own/src/lib.rs", "use std::fmt::Debug;\n"),
            ("first/second/Cargo.toml", second),
            ("first/second/shared/Cargo.toml", &shared),
            ("first/second/shared/src/lib.rs", "use std::fmt::Debug;\n"),
            ("first/second/mine/Cargo.toml", &mine),
            ("first/second/mine/src/lib.rs", "use std::fmt::Debug;\n"),
        ]),
        &[
            "members []",
            "unknown first/own/src/lib.rs [std::fmt::Debug] rust_nested_workspace_overlap",
            "unknown first/second/mine/src/lib.rs [std::fmt::Debug] rust_nested_workspace_overlap",
            "unknown first/second/shared/src/lib.rs [std::fmt::Debug] rust_nested_workspace_overlap",
        ],
    );
}

/// `package.workspace`, in both directions: a member the nested root claims says it belongs
/// elsewhere, and a package elsewhere says it belongs to the nested root.
#[test]
fn refused_when_package_workspace_contradicts_the_nested_root() {
    let outer = package("outer", "2021", "");
    let nested = "[workspace]\nmembers = [\"member\"]\n";
    let away = "[package]\nname = \"member\"\nversion = \"0.1.0\"\nedition = \"2021\"\nworkspace = \"../../elsewhere\"\n";
    let plain = package("member", "2021", "");
    let claims = "[package]\nname = \"stray\"\nversion = \"0.1.0\"\nedition = \"2021\"\nworkspace = \"../ws\"\n";
    // The member names another directory.
    expect(
        describe(&[
            ("Cargo.toml", &outer),
            ("src/lib.rs", "pub fn top() {}\n"),
            ("ws/Cargo.toml", nested),
            ("ws/member/Cargo.toml", away),
            ("ws/member/src/lib.rs", "use std::fmt::Debug;\n"),
        ]),
        &[
            "root src/lib.rs lib uniform=true externs=[] packages=[]",
            "members [outer]",
            "unknown ws/member/src/lib.rs [std::fmt::Debug] rust_nested_workspace_overlap",
        ],
    );
    // A package elsewhere names the nested root, which does not claim it.
    expect(
        describe(&[
            ("Cargo.toml", &outer),
            ("src/lib.rs", "pub fn top() {}\n"),
            ("ws/Cargo.toml", nested),
            ("ws/member/Cargo.toml", &plain),
            ("ws/member/src/lib.rs", "use std::fmt::Debug;\n"),
            ("stray/Cargo.toml", claims),
            ("stray/src/lib.rs", "use std::fmt::Debug;\n"),
        ]),
        &[
            "root src/lib.rs lib uniform=true externs=[] packages=[]",
            "members [outer]",
            "unknown stray/src/lib.rs [std::fmt::Debug] rust_module_ownership_unproved",
            "unknown ws/member/src/lib.rs [std::fmt::Debug] rust_nested_workspace_overlap",
        ],
    );
}

/// `package.workspace` that names the nested root from a member it claims is no
/// contradiction: the root is proved. The key withholds the member's edition proof, as it
/// does for a member of the checkout's root.
#[test]
fn a_member_whose_package_workspace_names_its_nested_root_is_proved() {
    let nested = "[workspace]\nmembers = [\"member\"]\n";
    let member = "[package]\nname = \"member\"\nversion = \"0.1.0\"\nedition = \"2021\"\nworkspace = \"..\"\n";
    expect(
        describe(&[
            ("src/lib.rs", "pub fn top() {}\n"),
            ("ws/Cargo.toml", nested),
            ("ws/member/Cargo.toml", member),
            (
                "ws/member/src/lib.rs",
                "mod a;\nuse a::X;\nuse std::fmt::Debug;\n",
            ),
            ("ws/member/src/a.rs", INNER_A),
        ]),
        &[
            "root ws/member/src/lib.rs lib uniform=false externs=[] packages=[]",
            "members [member]",
            "edge ws/member/src/lib.rs -> package std [std::fmt::Debug]",
            "edge ws/member/src/lib.rs -> ws/member/src/a.rs [a::X]",
        ],
    );
}

/// Containment: a library root outside its package. `../legacy/build.rs` is the build script
/// of an unclaimed package, and `../extras/lib.rs` a file no manifest names. Neither file,
/// nor the module beside it, gains an owner. An absolute `[lib] path` is refused too.
#[test]
fn refused_when_a_library_root_leaves_its_package() {
    let outer = package("outer", "2021", "");
    let legacy = package("legacy", "2021", "build = \"build.rs\"\n");
    let fixture = |path: &str| {
        let inner = package(
            "inner",
            "2021",
            &format!("[workspace]\n[lib]\npath = \"{path}\"\n"),
        );
        describe(&[
            ("Cargo.toml", &outer),
            ("src/lib.rs", "pub fn top() {}\n"),
            ("inner/Cargo.toml", &inner),
            ("inner/src/main.rs", "use std::fmt::Debug;\nfn main() {}\n"),
            ("legacy/Cargo.toml", &legacy),
            (
                "legacy/build.rs",
                "mod helper;\nfn main() { crate::helper::marker(); }\n",
            ),
            ("legacy/helper.rs", "pub fn marker() {}\n"),
            ("extras/lib.rs", "mod part;\nuse part::P;\n"),
            ("extras/part.rs", "pub struct P;\n"),
        ])
    };
    for path in ["../legacy/build.rs", "../extras/lib.rs"] {
        expect(
            fixture(path),
            &[
                "root src/lib.rs lib uniform=true externs=[] packages=[]",
                "members [outer]",
                "unknown extras/lib.rs [part::P] rust_module_ownership_unproved",
                "unknown inner/src/main.rs [std::fmt::Debug] rust_nested_workspace_overlap",
                "unknown legacy/build.rs [crate::helper::marker] rust_module_ownership_unproved",
            ],
        );
    }
    // An absolute target path anywhere withholds every edition proof of the source set, as
    // on the base commit.
    expect(
        fixture("/extras/lib.rs"),
        &[
            "root src/lib.rs lib uniform=false externs=[] packages=[]",
            "members [outer]",
            "unknown extras/lib.rs [part::P] rust_module_ownership_unproved",
            "unknown inner/src/main.rs [std::fmt::Debug] rust_nested_workspace_overlap",
            "unknown legacy/build.rs [crate::helper::marker] rust_module_ownership_unproved",
        ],
    );
}

/// Containment: a `members` or `exclude` entry that leaves the nested root's directory.
#[test]
fn refused_when_a_members_or_exclude_entry_leaves_the_nested_root() {
    let outer = package("outer", "2021", "");
    let side = package("side", "2021", "");
    for workspace in [
        "[workspace]\nmembers = [\"../side\"]\n",
        "[workspace]\nexclude = [\"../side\"]\n",
    ] {
        let inner = package("inner", "2021", workspace);
        expect(
            describe(&[
                ("Cargo.toml", &outer),
                ("src/lib.rs", "pub fn top() {}\n"),
                ("inner/Cargo.toml", &inner),
                ("inner/src/lib.rs", "use std::fmt::Debug;\n"),
                ("side/Cargo.toml", &side),
                ("side/src/lib.rs", "use std::fmt::Debug;\n"),
            ]),
            &[
                "root src/lib.rs lib uniform=true externs=[] packages=[]",
                "members [outer]",
                "unknown inner/src/lib.rs [std::fmt::Debug] rust_nested_workspace_overlap",
                "unknown side/src/lib.rs [std::fmt::Debug] rust_module_ownership_unproved",
            ],
        );
    }
}

/// Module directories, the same: a member of the checkout's root and the nested package name
/// one library file. It is the outer member's crate root, as on the base commit.
#[test]
fn refused_when_two_packages_name_one_library_file() {
    let outer = "[workspace]\nmembers = [\"host\"]\n";
    let host = package(
        "host",
        "2021",
        "[lib]\npath = \"inner/src/lib.rs\"\n[dependencies]\nserde = \"1\"\n",
    );
    let inner = package("inner", "2021", "[workspace]\n");
    expect(
        describe(&[
            ("Cargo.toml", outer),
            ("host/Cargo.toml", &host),
            ("host/inner/Cargo.toml", &inner),
            ("host/inner/src/lib.rs", INNER_LIB),
            ("host/inner/src/a.rs", INNER_A),
            (
                "host/inner/src/main.rs",
                "use std::fmt::Debug;\nfn main() {}\n",
            ),
        ]),
        &[
            "root host/inner/src/lib.rs lib uniform=false externs=[] packages=[]",
            "members [host]",
            "declares host/src/main.rs serde from [host/Cargo.toml#dependencies]",
            "edge host/inner/src/lib.rs -> host/inner/src/a.rs [a::X]",
            "edge host/inner/src/lib.rs -> package std [std::fmt::Debug]",
            "unknown host/inner/src/lib.rs [serde::Serialize] rust_export_name_set_unknown",
            "unknown host/inner/src/main.rs [std::fmt::Debug] rust_nested_workspace_overlap",
        ],
    );
}

/// Module directories, below the checkout's own `src`: a module of the outer crate is a
/// nested crate root (`mod.rs`), and an ordinary module is reached by two crates
/// (`leaf.rs`). Both resolve in the outer crate, as on the base commit.
#[test]
fn refused_when_a_nested_crate_lives_in_the_outer_crates_modules() {
    let outer = package("outer", "2021", "");
    for (lib, nested) in [("mod.rs", ""), ("nested.rs", "mod leaf;\n")] {
        let inner = package(
            "inner",
            "2021",
            &format!("[workspace]\n[lib]\npath = \"{lib}\"\n"),
        );
        expect(
            describe(&[
                ("Cargo.toml", &outer),
                ("src/lib.rs", "mod inner;\npub fn top() {}\n"),
                ("src/inner/Cargo.toml", &inner),
                (
                    "src/inner/mod.rs",
                    "mod leaf;\npub fn here() { crate::top(); }\n",
                ),
                ("src/inner/leaf.rs", "pub fn leaf() { crate::top(); }\n"),
                ("src/inner/nested.rs", nested),
            ]),
            &[
                "root src/lib.rs lib uniform=true externs=[] packages=[]",
                "members [outer]",
                "edge src/inner/leaf.rs -> src/lib.rs [crate::top]",
                "edge src/inner/mod.rs -> src/lib.rs [crate::top]",
            ],
        );
    }
}

/// Module directories, above and below a package another root claims: the nested root's
/// library directory holds an outer member's, and an outer member's holds the nested
/// root's.
#[test]
fn refused_when_module_directories_nest_across_roots() {
    // Above: the nested root's library is `a/lib.rs`, and the outer member is `a/b`.
    let outer = "[workspace]\nmembers = [\"a/b\"]\n";
    let above = package("above", "2021", "[workspace]\n[lib]\npath = \"lib.rs\"\n");
    let b = package("b", "2021", "");
    expect(
        describe(&[
            ("Cargo.toml", outer),
            ("a/Cargo.toml", &above),
            ("a/lib.rs", "use std::fmt::Debug;\n"),
            ("a/b/Cargo.toml", &b),
            ("a/b/src/lib.rs", "mod c;\nuse c::C;\n"),
            ("a/b/src/c.rs", "pub struct C;\n"),
        ]),
        &[
            "root a/b/src/lib.rs lib uniform=true externs=[] packages=[]",
            "members [b]",
            "edge a/b/src/lib.rs -> a/b/src/c.rs [c::C]",
            "unknown a/lib.rs [std::fmt::Debug] rust_nested_workspace_overlap",
        ],
    );
    // Below: the outer member's library is `host/lib.rs`, and the nested root is `host/tool`.
    let outer = "[workspace]\nmembers = [\"host\"]\n";
    let host = package("host", "2021", "[lib]\npath = \"lib.rs\"\n");
    let tool = package("tool", "2021", "[workspace]\n");
    expect(
        describe(&[
            ("Cargo.toml", outer),
            ("host/Cargo.toml", &host),
            ("host/lib.rs", "mod c;\nuse c::C;\n"),
            ("host/c.rs", "pub struct C;\n"),
            ("host/tool/Cargo.toml", &tool),
            ("host/tool/src/lib.rs", "use std::fmt::Debug;\n"),
        ]),
        &[
            "root host/lib.rs lib uniform=true externs=[] packages=[]",
            "members [host]",
            "edge host/lib.rs -> host/c.rs [c::C]",
            "unknown host/tool/src/lib.rs [std::fmt::Debug] rust_nested_workspace_overlap",
        ],
    );
}

// ---------------------------------------------------------------------------------------
// Not nested roots.
// ---------------------------------------------------------------------------------------

/// A manifest with both `[workspace]` and `package.workspace` that the outer root lists, and
/// an outer member below a nested manifest that does not parse: both are the outer root's
/// members, as on the base commit.
#[test]
fn manifests_that_are_no_nested_root_change_nothing() {
    let outer = "[workspace]\nmembers = [\"both\", \"broken/member\"]\n";
    let both = "[package]\nname = \"both\"\nversion = \"0.1.0\"\nedition = \"2021\"\nworkspace = \"..\"\n[workspace]\n";
    let member = package("member", "2021", "");
    expect(
        describe(&[
            ("Cargo.toml", outer),
            ("both/Cargo.toml", both),
            ("both/src/lib.rs", "mod a;\nuse a::X;\n"),
            ("both/src/a.rs", INNER_A),
            ("broken/Cargo.toml", "[workspace"),
            ("broken/src/lib.rs", "use std::fmt::Debug;\n"),
            ("broken/member/Cargo.toml", &member),
            ("broken/member/src/lib.rs", "mod a;\nuse a::X;\n"),
            ("broken/member/src/a.rs", INNER_A),
        ]),
        &[
            "root both/src/lib.rs lib uniform=false externs=[] packages=[]",
            "root broken/member/src/lib.rs lib uniform=true externs=[] packages=[]",
            "members [both,member]",
            "edge both/src/lib.rs -> both/src/a.rs [a::X]",
            "edge broken/member/src/lib.rs -> broken/member/src/a.rs [a::X]",
            "unknown broken/src/lib.rs [std::fmt::Debug] rust_module_ownership_unproved",
        ],
    );
}

// ---------------------------------------------------------------------------------------
// Readings the source review of slice 1 ruled on. Each was added with the result the
// implementation gave before the ruling; "Expected change" marks what the fix changed.
// ---------------------------------------------------------------------------------------

/// A root reserves its own manifest even when it is virtual. Two nested roots, one listing
/// the other's virtual manifest: both are refused.
#[test]
fn two_nested_roots_one_listing_the_others_virtual_manifest_are_both_refused() {
    let leaf = package("leaf", "2021", "");
    expect(
        describe(&[
            ("src/lib.rs", "pub fn top() {}\n"),
            ("a/Cargo.toml", "[workspace]\nmembers = [\"b\"]\n"),
            ("a/b/Cargo.toml", "[workspace]\nmembers = [\"leaf\"]\n"),
            ("a/b/leaf/Cargo.toml", &leaf),
            ("a/b/leaf/src/lib.rs", "use std::fmt::Debug;\n"),
        ]),
        &[
            "members []",
            "unknown a/b/leaf/src/lib.rs [std::fmt::Debug] rust_nested_workspace_overlap",
        ],
    );
}

/// The checkout's root lists a nested virtual root's manifest: the nested root is refused
/// and the checkout root's proofs stay. The virtual manifest is no package, so the outer
/// root lists it as a manifest that proves nothing, as on the base commit.
#[test]
fn the_checkout_root_listing_a_nested_virtual_manifest_refuses_the_nested_root() {
    let outer = package(
        "outer",
        "2021",
        "[workspace]\nmembers = [\"tools\", \"m\"]\n",
    );
    let m = package("m", "2021", "");
    let leaf = package("leaf", "2021", "");
    expect(
        describe(&[
            ("Cargo.toml", &outer),
            ("src/lib.rs", "pub fn top() {}\n"),
            ("m/Cargo.toml", &m),
            ("m/src/lib.rs", "use std::fmt::Debug;\n"),
            ("tools/Cargo.toml", "[workspace]\nmembers = [\"leaf\"]\n"),
            ("tools/leaf/Cargo.toml", &leaf),
            ("tools/leaf/src/lib.rs", "use std::fmt::Debug;\n"),
        ]),
        &[
            "root m/src/lib.rs lib uniform=true externs=[] packages=[]",
            "root src/lib.rs lib uniform=true externs=[] packages=[]",
            "members [m,outer]",
            "unproved tools/Cargo.toml",
            "edge m/src/lib.rs -> package std [std::fmt::Debug]",
            "unknown tools/leaf/src/lib.rs [std::fmt::Debug] rust_nested_workspace_overlap",
        ],
    );
}

/// A checkout root manifest that does not parse, and one whose `[workspace]` cannot be
/// read, give no checkout model. A nested root is still proved from its own manifest, the
/// conventional `src/lib.rs` stays a crate root and the root manifest is still reported.
#[test]
fn a_checkout_root_with_no_model_does_not_stop_a_nested_proof() {
    let inner = package(
        "inner",
        "2021",
        "[workspace]\n[dependencies]\nserde = \"1\"\n",
    );
    for root in ["[workspace", "[workspace]\nmembers = 1\n"] {
        expect(
            describe(&[
                ("Cargo.toml", root),
                ("src/lib.rs", OUTER_LIB),
                ("src/m.rs", OUTER_M),
                ("inner/Cargo.toml", &inner),
                ("inner/src/lib.rs", INNER_LIB),
                ("inner/src/a.rs", INNER_A),
            ]),
            &[
                "root inner/src/lib.rs lib uniform=true externs=[] packages=[serde=serde]",
                "members [inner]",
                "declares inner/src/lib.rs serde from [inner/Cargo.toml#dependencies]",
                "unproved Cargo.toml",
                "edge inner/src/lib.rs -> inner/src/a.rs [a::X]",
                "edge inner/src/lib.rs -> package serde [serde::Serialize]",
                "edge inner/src/lib.rs -> package std [std::fmt::Debug]",
                "edge src/lib.rs -> src/m.rs [m::Y]",
                "edge src/m.rs -> src/lib.rs [crate::top]",
            ],
        );
    }
}

/// Module directories are those of the targets the member model admits. `tools` has
/// `autobins = false` and its library in `code/`, so it has no crate root in `tools/src`,
/// and the workspace at `tools/src/service` is disjoint from it. Cargo lists just the two
/// library targets. Expected change: both proved, where both were refused.
#[test]
fn a_package_holds_no_module_directory_for_a_target_it_does_not_have() {
    let service = package("service", "2021", "[workspace]\n");
    let files = |tools| {
        describe(&[
            ("src/lib.rs", "pub fn top() {}\n"),
            ("tools/Cargo.toml", tools),
            ("tools/code/lib.rs", "mod a;\nuse a::X;\n"),
            ("tools/code/a.rs", INNER_A),
            ("tools/src/service/Cargo.toml", &service),
            ("tools/src/service/src/lib.rs", "mod a;\nuse a::X;\n"),
            ("tools/src/service/src/a.rs", INNER_A),
        ])
    };
    let tools = "[package]\nname = \"tools\"\nversion = \"0.1.0\"\nedition = \"2021\"\nautobins = false\n[lib]\npath = \"code/lib.rs\"\n[workspace]\n";
    expect(
        files(tools),
        &[
            "root tools/code/lib.rs lib uniform=true externs=[] packages=[]",
            "root tools/src/service/src/lib.rs lib uniform=true externs=[] packages=[]",
            "members [service,tools]",
            "edge tools/code/lib.rs -> tools/code/a.rs [a::X]",
            "edge tools/src/service/src/lib.rs -> tools/src/service/src/a.rs [a::X]",
        ],
    );
    // The control: with target discovery on, `tools/src/main.rs` is a candidate the model
    // admits, so `tools/src` holds its modules and both roots are refused.
    expect(
        files(&tools.replace("autobins = false\n", "")),
        &[
            "members []",
            "unknown tools/code/lib.rs [a::X] rust_nested_workspace_overlap",
            "unknown tools/src/service/src/lib.rs [a::X] rust_nested_workspace_overlap",
        ],
    );
}

/// Containment: a drive-qualified `members` or `exclude` entry is outside the nested proof's
/// relative path model. Expected change: refused, where it was proved.
#[test]
fn a_drive_qualified_members_or_exclude_entry_of_a_nested_root() {
    for workspace in [
        "[workspace]\nmembers = [\"C:/outside\"]\n",
        "[workspace]\nexclude = [\"C:/outside\"]\n",
    ] {
        let inner = package("inner", "2021", workspace);
        expect(
            describe(&[
                ("src/lib.rs", "pub fn top() {}\n"),
                ("inner/Cargo.toml", &inner),
                ("inner/src/lib.rs", "use std::fmt::Debug;\n"),
            ]),
            &[
                "members []",
                "unknown inner/src/lib.rs [std::fmt::Debug] rust_nested_workspace_overlap",
            ],
        );
    }
}

/// The control: how the checkout root's own `members` and `exclude` are matched does not
/// change. A drive-qualified entry there names nothing and the other members are proved.
#[test]
fn a_drive_qualified_entry_of_the_checkout_root_matches_as_before() {
    let m = package("m", "2021", "");
    for workspace in [
        "[workspace]\nmembers = [\"C:/outside\", \"m\"]\n",
        "[workspace]\nmembers = [\"m\"]\nexclude = [\"C:/outside\"]\n",
    ] {
        expect(
            describe(&[
                ("Cargo.toml", workspace),
                ("m/Cargo.toml", &m),
                ("m/src/lib.rs", "use std::fmt::Debug;\n"),
            ]),
            &[
                "root m/src/lib.rs lib uniform=true externs=[] packages=[]",
                "members [m]",
                "edge m/src/lib.rs -> package std [std::fmt::Debug]",
            ],
        );
    }
}

/// A refused root above a proved one. Only the no-ownership reason changes: a file with no
/// owner under the deeper proved root has the refusal's reason, and the sites of the crate
/// that root proves resolve as they would alone.
#[test]
fn a_refused_root_above_a_proved_one_relabels_only_unowned_files() {
    let above = package("above", "2021", "[workspace]\nmembers = [\"../side\"]\n");
    let deep = package("deep", "2021", "[workspace]\n");
    expect(
        describe(&[
            ("src/lib.rs", "pub fn top() {}\n"),
            ("above/Cargo.toml", &above),
            ("above/src/lib.rs", "use std::fmt::Debug;\n"),
            ("above/deep/Cargo.toml", &deep),
            (
                "above/deep/src/lib.rs",
                "mod a;\nuse a::X;\nuse std::fmt::Debug;\n",
            ),
            ("above/deep/src/a.rs", INNER_A),
            ("above/deep/src/orphan.rs", "use std::fmt::Debug;\n"),
            ("above/deep/tests/t.rs", "use std::fmt::Debug;\n"),
        ]),
        &[
            "root above/deep/src/lib.rs lib uniform=true externs=[] packages=[]",
            "members [deep]",
            "edge above/deep/src/lib.rs -> above/deep/src/a.rs [a::X]",
            "edge above/deep/src/lib.rs -> package std [std::fmt::Debug]",
            "unknown above/deep/src/orphan.rs [std::fmt::Debug] rust_nested_workspace_overlap",
            "unknown above/deep/tests/t.rs [std::fmt::Debug] rust_nested_workspace_overlap",
            "unknown above/src/lib.rs [std::fmt::Debug] rust_nested_workspace_overlap",
        ],
    );
}

/// A `[lib] path` that is not a string is no escaping path. Its package is not proved and is
/// listed; its sibling is proved.
#[test]
fn a_non_string_library_path_leaves_only_its_package_unproved() {
    let good = package("good", "2021", "");
    let bad = package("bad", "2021", "[lib]\npath = 3\n");
    expect(
        describe(&[
            ("src/lib.rs", "pub fn top() {}\n"),
            (
                "ws/Cargo.toml",
                "[workspace]\nmembers = [\"good\", \"bad\"]\n",
            ),
            ("ws/good/Cargo.toml", &good),
            ("ws/good/src/lib.rs", "use std::fmt::Debug;\n"),
            ("ws/bad/Cargo.toml", &bad),
            ("ws/bad/src/lib.rs", "use std::fmt::Debug;\n"),
        ]),
        &[
            "root ws/good/src/lib.rs lib uniform=true externs=[] packages=[]",
            "members [good]",
            "unproved ws/bad/Cargo.toml",
            "edge ws/good/src/lib.rs -> package std [std::fmt::Debug]",
            "unknown ws/bad/src/lib.rs [std::fmt::Debug] rust_module_ownership_unproved",
        ],
    );
}

/// #1269: the unproved manifests are in one path order across workspaces, an outer member
/// after a nested member that sorts before it. Expected change: path order, where the outer
/// root's list came first.
#[test]
fn unproved_manifests_are_in_path_order_across_workspaces() {
    expect(
        describe(&[
            ("Cargo.toml", "[workspace]\nmembers = [\"z\"]\n"),
            ("z/Cargo.toml", "[package"),
            ("z/src/lib.rs", "pub fn z() {}\n"),
            ("a/Cargo.toml", "[workspace]\nmembers = [\"broken\"]\n"),
            ("a/broken/Cargo.toml", "[package"),
            ("a/broken/src/lib.rs", "pub fn a() {}\n"),
        ])
        .into_iter()
        .filter(|line| line.starts_with("unproved "))
        .collect(),
        &["unproved a/broken/Cargo.toml", "unproved z/Cargo.toml"],
    );
}
