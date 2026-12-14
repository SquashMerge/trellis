//! #1671: a Rust module path is looked up per crate, from its root down, with work bounded
//! by crates and the depth of their module trees, never every reached document, borrowing
//! the path, and stopping when its check fails.
use super::*;

fn key(path: &str) -> DocumentKey {
    DocumentKey {
        source_set_id: "s".into(),
        language: "rust".into(),
        path: path.into(),
    }
}

fn from_chains(chains: &[(&str, &[&str])]) -> RustCrates {
    let mut roots = BTreeMap::new();
    for (root, reached) in chains {
        roots.insert(key(root), ((*root).to_owned(), true));
        for path in *reached {
            roots.insert(key(path), ((*root).to_owned(), true));
        }
    }
    RustCrates::from_roots(Default::default(), roots)
}

/// `crates` crate roots `crates/c<i>/src/lib.rs`, each reaching itself and `modules`
/// files `crates/c<i>/src/m<j>.rs`, plus a binary root reaching only itself.
fn crates(crates: usize, modules: usize) -> RustCrates {
    let mut roots = BTreeMap::new();
    for i in 0..crates {
        let root = format!("crates/c{i}/src/lib.rs");
        roots.insert(key(&root), (root.clone(), true));
        for j in 0..modules {
            roots.insert(
                key(&format!("crates/c{i}/src/m{j}.rs")),
                (root.clone(), true),
            );
        }
    }
    roots.insert(key("src/main.rs"), ("src/main.rs".into(), true));
    RustCrates::from_roots(Default::default(), roots)
}

/// The keys, each checked to belong to the document path it comes by, and the checks.
fn keys(crates: &RustCrates, path: &str) -> (BTreeSet<String>, usize) {
    let mut checks = 0;
    let by_document = crates
        .module_path_keys(path, &mut || {
            checks += 1;
            Ok(())
        })
        .unwrap();
    let mut keys = BTreeSet::new();
    for (document, derived) in by_document {
        for key in derived {
            assert!(
                key.starts_with(&format!("{document}::")),
                "{key} by {document}"
            );
            keys.insert(key);
        }
    }
    (keys, checks)
}

/// The helper before the per-crate index: every reached document's module path, from its
/// file path, as a proper prefix of the segments.
fn scanned_keys(crates: &RustCrates, segments: &[&str]) -> BTreeSet<String> {
    let mut keys = BTreeSet::new();
    for (document, (root, _)) in &crates.roots {
        let path = document.path.as_str();
        let module: Vec<&str> = if path == root {
            Vec::new()
        } else {
            let directory = root.rsplit_once('/').map_or("", |(directory, _)| directory);
            let below = if directory.is_empty() {
                Some(path)
            } else {
                path.strip_prefix(directory)
                    .and_then(|rest| rest.strip_prefix('/'))
            };
            let Some(module) = below.and_then(|below| {
                below
                    .strip_suffix("/mod.rs")
                    .or_else(|| below.strip_suffix(".rs"))
            }) else {
                continue;
            };
            module.split('/').collect()
        };
        if module.len() < segments.len() && segments.starts_with(&module) {
            keys.insert(format!("{path}::{}", segments[module.len()..].join("::")));
        }
    }
    keys
}

#[test]
fn module_path_keys_match_the_scanned_module_tree_exactly() {
    let crates = from_chains(&[
        (
            "src/lib.rs",
            &[
                "src/a.rs",
                "src/a/b.rs",
                "src/a/b/c.rs",
                "src/nested/mod.rs",
                "src/nested/leaf.rs",
                "src/deep/mod.rs",
                "src/deep/x/mod.rs",
            ],
        ),
        ("lib.rs", &["m.rs", "n/mod.rs", "n/o.rs"]),
        ("src/main.rs", &[]),
        ("src/bin/tool.rs", &["src/bin/helper.rs"]),
    ]);
    for path in [
        "f",
        "a::f",
        "a::b::f",
        "a::b::c::f",
        "a::b::c::d::f",
        "a::x::f",
        "nested::f",
        "nested::leaf::f",
        "nested::mod::item",
        "nested::leaf::mod::f",
        "deep::x::f",
        "deep::y::f",
        "m::f",
        "n::f",
        "n::o::f",
        "main::f",
        "tool::f",
        "helper::f",
        "bin::helper::f",
        "lib::f",
    ] {
        let segments: Vec<&str> = path.split("::").collect();
        let (found, _) = keys(&crates, path);
        assert_eq!(found, scanned_keys(&crates, &segments), "{path}");
    }
    // `mod.rs` is its directory's module only: there is no module named `mod`.
    let (found, _) = keys(&crates, "nested::mod::item");
    assert!(!found.contains("src/nested/mod.rs::item"), "{found:?}");
    let (found, _) = keys(&crates, "nested::item");
    assert!(found.contains("src/nested/mod.rs::item"), "{found:?}");
}

#[test]
fn module_path_work_scales_with_crates_and_tree_depth_not_documents() {
    let few = crates(60, 4);
    let many = crates(60, 40);
    // One check up front, one per crate, and one per module prefix down to the first
    // prefix with nothing below it: the same for 4 or 40 modules per crate.
    for (path, expected_checks) in [
        ("f", 1 + 61),
        ("m3::f", 1 + 61 * 2),
        ("m3::inner::f", 1 + 61 * 2),
        ("absent::deeper::still::f", 1 + 61 * 2),
    ] {
        let (expected, checks) = keys(&few, path);
        let (found, more_checks) = keys(&many, path);
        assert_eq!(found, expected, "{path}");
        assert_eq!(checks, expected_checks, "{path}");
        assert_eq!(more_checks, checks, "{path}");
    }
    // The 60 `m3.rs` files, and an inline `mod m3` that any of the 61 roots could hold.
    let (found, _) = keys(&many, "m3::f");
    assert_eq!(found.len(), 121);
    assert!(found.contains("crates/c7/src/m3.rs::f"));
    assert!(found.contains("crates/c7/src/lib.rs::m3::f"));
    // A root's own file is its crate's empty module path, never the module `main`; only an
    // inline `mod main` in a root remains a candidate.
    let (found, _) = keys(&many, "main::f");
    assert!(!found.contains("src/main.rs::f"), "{found:?}");
    assert!(found.contains("src/main.rs::main::f"), "{found:?}");
}

/// A selector near the 16 KiB request cap costs one check and no key with no crates, and
/// stops at its first segment in each crate otherwise: nothing walks or copies every rest
/// of the path.
#[test]
fn module_path_work_is_bounded_for_a_large_selector() {
    let path = vec!["segment"; 1_990].join("::");
    assert!(path.len() > 15_900);
    let (found, checks) = keys(&RustCrates::default(), &path);
    assert!(found.is_empty());
    assert_eq!(checks, 1);
    let (found, checks) = keys(&crates(60, 40), &path);
    // Each root's inline-module candidate, and nothing below a missing `segment` module.
    assert_eq!(found.len(), 61);
    assert_eq!(checks, 1 + 61 * 2);
}

#[test]
fn module_path_generation_stops_with_its_check() {
    let crates = crates(60, 40);
    let mut checks = 0;
    let error = crates
        .module_path_keys("m3::f", &mut || {
            checks += 1;
            anyhow::ensure!(checks < 10, "deadline_exceeded: explore read");
            Ok(())
        })
        .unwrap_err();
    assert_eq!(error.to_string(), "deadline_exceeded: explore read");
    assert_eq!(checks, 10);
}
