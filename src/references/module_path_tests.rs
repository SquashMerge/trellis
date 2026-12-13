//! #1671: a Rust module path is looked up per crate, with work that grows with crates and
//! segments, never with every reached document, and that stops when its check fails.
use super::*;

fn key(path: &str) -> DocumentKey {
    DocumentKey {
        source_set_id: "s".into(),
        language: "rust".into(),
        path: path.into(),
    }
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

fn keys(crates: &RustCrates, segments: &[&str]) -> (BTreeSet<String>, usize) {
    let mut checks = 0;
    let keys = crates
        .module_path_keys(segments, &mut || {
            checks += 1;
            Ok(())
        })
        .unwrap();
    (keys, checks)
}

#[test]
fn module_path_work_scales_with_crates_and_segments_not_documents() {
    let few = crates(60, 4);
    let many = crates(60, 40);
    for segments in [&["m3", "f"][..], &["f"], &["m3", "inner", "f"]] {
        let (expected, checks) = keys(&few, segments);
        let (found, more_checks) = keys(&many, segments);
        assert_eq!(found, expected, "{segments:?}");
        // One probe per crate and per module prefix: 61 crates, the same for 4 or 40
        // modules each.
        assert_eq!(checks, 61 * segments.len(), "{segments:?}");
        assert_eq!(more_checks, checks, "{segments:?}");
    }
    // The 60 `m3.rs` files, and an inline `mod m3` that any of the 61 roots could hold.
    let (found, _) = keys(&many, &["m3", "f"]);
    assert_eq!(found.len(), 121);
    assert!(found.contains("crates/c7/src/m3.rs::f"));
    assert!(found.contains("crates/c7/src/lib.rs::m3::f"));
    let (found, _) = keys(&many, &["f"]);
    assert_eq!(found.len(), 61);
    assert!(found.contains("src/main.rs::f"));
    // A root's own file is its crate's empty module path, never the module `main`; only an
    // inline `mod main` in a root remains a candidate.
    let (found, _) = keys(&many, &["main", "f"]);
    assert!(!found.contains("src/main.rs::f"), "{found:?}");
    assert!(found.contains("src/main.rs::main::f"), "{found:?}");
    assert_eq!(found.len(), 61);
}

#[test]
fn module_path_generation_stops_with_its_check() {
    let crates = crates(60, 40);
    let mut checks = 0;
    let error = crates
        .module_path_keys(&["m3", "f"], &mut || {
            checks += 1;
            anyhow::ensure!(checks < 10, "deadline_exceeded: explore read");
            Ok(())
        })
        .unwrap_err();
    assert_eq!(error.to_string(), "deadline_exceeded: explore read");
    assert_eq!(checks, 10);
}
