// The native extractor's build-time producer hash inputs (Decision 0005,
// 2026-10 amendment). `build.rs` and the guard test in
// `src/extractor_inputs_tests.rs` both `include!` this file, so the hashed
// list and the checked list cannot diverge.

/// Every source file whose code can change a stored native fact, graph or
/// class projection, or their canonical bytes. The guard test fails if one of
/// these modules uses a crate module that is neither listed here nor named in
/// its explicit non-extraction allowlist.
///
/// - `native_evidence`: tree-sitter measurement, revision headers.
/// - `native_evidence/extract`, `native_evidence/validate`: the per-document walk and the
///   structural checks, moved out of `native_evidence`.
/// - `native_records`: the native record types, the producer descriptor constants, the
///   lookup-key normalization, the extraction-input inventory and contexts and the document
///   witness, moved out of `native_evidence`.
/// - `native_ids`: canonical JSON, digests and ID minting.
/// - `indexer*`: graph projection and per-language native kinds.
/// - `graph_projection`: one document's graph rows from its native facts and their
///   write-time check, moved out of `indexer`.
/// - `classes`: class extraction.
/// - `class_catalog`: the class catalog's composition and budget fit, moved out of `classes`.
/// - `evidence_budget`, `evidence_limits`: the per-document budgets and their charging.
/// - `measured_parse` (addition): the parse-work budget of a Rust parse (#1282).
/// - `search_card`, `search_capture`, `search_card_records`: the stored search cards,
///   their capture and their record types.
/// - `model` (addition): the graph `Symbol`/`CallSite`/`ControlRegion` types
///   whose serde shape is the stored graph payload and projection hash input.
/// - `source_shapes`: the TypeScript grammar choice and what a declaration is by its source,
///   moved out of `indexer_ts` and `indexer_java`.
/// - `parallel` (addition): the ordered worker map whose ordering contract
///   keeps extraction output byte-identical to a sequential run.
pub const EXTRACTION_MODULES: &[&str] = &[
    "src/class_catalog.rs",
    "src/classes.rs",
    "src/indexer.rs",
    "src/indexer_java.rs",
    "src/indexer_python.rs",
    "src/indexer_rust.rs",
    "src/indexer_ts.rs",
    "src/graph_projection.rs",
    "src/evidence_budget.rs",
    "src/evidence_limits.rs",
    "src/measured_parse.rs",
    "src/model.rs",
    "src/native_evidence.rs",
    "src/native_evidence/extract.rs",
    "src/native_evidence/validate.rs",
    "src/native_ids.rs",
    "src/native_records.rs",
    "src/native_rust_macros.rs",
    "src/parallel.rs",
    "src/search_card.rs",
    "src/search_card_records.rs",
    "src/search_capture.rs",
    "src/skipped_source.rs",
    "src/source_shapes.rs",
];

/// Fixture conversion is compiled only for test-support captures. It must not
/// invalidate release indexes when the adapter changes.
const TEST_SUPPORT_EXTRACTION_MODULES: &[&str] = &["src/native_capture.rs"];

pub fn extraction_modules(test_support: bool) -> impl Iterator<Item = &'static str> {
    EXTRACTION_MODULES
        .iter()
        .chain(if test_support {
            TEST_SUPPORT_EXTRACTION_MODULES
        } else {
            &[]
        })
        .copied()
}

/// `Cargo.toml` dependencies whose code runs during extraction and reaches
/// stored facts, by the dependency names Trellis uses: the tree-sitter runtime
/// and grammars, Unicode normalization of lookup keys, the JSON writer behind
/// payloads and canonical bytes, and the SCIP presentation decoder used by
/// graph projection. Each name is resolved through its `package = "…"` rename
/// to the `Cargo.lock` package that is hashed, so a renamed grammar stays in
/// the hash (#1471). Every tree-sitter dependency must be listed here; see
/// `extraction_crate_lines`.
pub const EXTRACTION_DEPENDENCIES: &[&str] = &[
    "tree-sitter",
    // Only the decider's packet builder (src/decider/segment.rs, a declared non-native
    // parser) parses Go. It is listed because every tree-sitter dependency must be; its
    // Cargo.lock line is hashed by the `tree-sitter*` crate rule (Decision 0005) either way.
    "tree-sitter-go",
    "tree-sitter-java",
    "tree-sitter-javascript",
    "tree-sitter-python",
    "tree-sitter-rust",
    "tree-sitter-typescript",
    "icu_normalizer",
    "serde_json",
    "protobuf",
    "scip",
];

/// `Cargo.lock` packages hashed by package name, which covers indirect
/// dependencies: every `tree-sitter*` package (Decision 0005), including the
/// grammars' `tree-sitter-language`, and the normalization data
/// `icu_normalizer_data`. An entry ending in `*` is a name prefix.
pub const EXTRACTION_CRATES: &[&str] = &["tree-sitter*", "icu_normalizer_data"];

/// The build-time producer hash: SHA-256 over a domain tag, each listed module
/// path and its exact bytes, the selected `Cargo.lock` package lines and the
/// `test-support` feature flag. `modules` must follow `extraction_modules(test_support)`.
pub fn extractor_hash(
    modules: &[(&str, &[u8])],
    cargo_toml: &str,
    cargo_lock: &str,
    test_support: bool,
) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(b"trellis.native-extractor-build.v1\0");
    for (path, bytes) in modules {
        hasher.update(path.as_bytes());
        hasher.update(b"\0");
        hasher.update(bytes.len().to_string().as_bytes());
        hasher.update(b"\0");
        hasher.update(bytes);
        hasher.update(b"\0");
    }
    hasher.update(b"crates\0");
    for line in extraction_crate_lines(cargo_toml, cargo_lock) {
        hasher.update(line.as_bytes());
        hasher.update(b"\n");
    }
    hasher.update(if test_support {
        b"test-support:1".as_slice()
    } else {
        b"test-support:0".as_slice()
    });
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// `name version checksum` for each selected `Cargo.lock` package, sorted:
/// the package each `EXTRACTION_DEPENDENCIES` name resolves to, and the
/// packages `EXTRACTION_CRATES` names.
///
/// A dependency name bound to different packages in different target tables
/// selects all of them.
///
/// Panics, failing the build, when a listed dependency is not a `Cargo.toml`
/// dependency, when one of its packages or a listed crate is absent from
/// `Cargo.lock`, and when a tree-sitter dependency is unlisted. A normal
/// dependency, target specific ones included, is a tree-sitter dependency when
/// its name or package names `tree-sitter`, or when its locked package depends
/// on `tree-sitter` or `tree-sitter-language`, as every grammar does.
pub fn extraction_crate_lines(cargo_toml: &str, cargo_lock: &str) -> Vec<String> {
    let manifest: toml::Table = cargo_toml.parse().expect("Cargo.toml is TOML");
    let lock: toml::Table = cargo_lock.parse().expect("Cargo.lock is TOML");
    let packages = lock
        .get("package")
        .and_then(toml::Value::as_array)
        .expect("Cargo.lock lists packages");
    let field = |package: &toml::Value, key: &str| -> String {
        package
            .get(key)
            .and_then(toml::Value::as_str)
            .unwrap_or("")
            .to_owned()
    };
    let target_dependencies = manifest
        .get("target")
        .and_then(toml::Value::as_table)
        .into_iter()
        .flat_map(|targets| targets.values())
        .filter_map(|target| target.get("dependencies"));
    // Every (dependency name, package) pair: target tables may bind one name to different
    // packages, and each of them is hashed.
    let mut dependencies = std::collections::BTreeSet::new();
    for table in manifest
        .get("dependencies")
        .into_iter()
        .chain(target_dependencies)
        .filter_map(toml::Value::as_table)
    {
        for (name, spec) in table {
            let package = spec.get("package").and_then(toml::Value::as_str);
            dependencies.insert((name.as_str(), package.unwrap_or(name)));
        }
    }
    let builds_on_tree_sitter = |package: &str| {
        packages.iter().any(|locked| {
            field(locked, "name") == package
                && locked
                    .get("dependencies")
                    .and_then(toml::Value::as_array)
                    .is_some_and(|uses| {
                        uses.iter().any(|used| {
                            let used = used.as_str().and_then(|used| used.split(' ').next());
                            matches!(used, Some("tree-sitter" | "tree-sitter-language"))
                        })
                    })
        })
    };
    for (name, package) in &dependencies {
        let named = [name, package]
            .iter()
            .any(|name| name.replace('_', "-").contains("tree-sitter"));
        if named || builds_on_tree_sitter(package) {
            assert!(
                EXTRACTION_DEPENDENCIES.contains(name),
                "tree-sitter dependency {name} is not listed in EXTRACTION_DEPENDENCIES"
            );
        }
    }
    let mut selected = Vec::new();
    for name in EXTRACTION_DEPENDENCIES {
        let resolved: Vec<&str> = dependencies
            .iter()
            .filter(|(dependency, _)| dependency == name)
            .map(|(_, package)| *package)
            .collect();
        assert!(
            !resolved.is_empty(),
            "extraction dependency {name} is not a Cargo.toml dependency"
        );
        for package in resolved {
            assert!(
                packages
                    .iter()
                    .any(|locked| field(locked, "name") == package),
                "extraction dependency {name} (package {package}) is missing from Cargo.lock"
            );
            selected.push(package);
        }
    }
    let listed = |entry: &str, name: &str| match entry.strip_suffix('*') {
        Some(prefix) => name.starts_with(prefix),
        None => name == entry,
    };
    for entry in EXTRACTION_CRATES {
        assert!(
            packages
                .iter()
                .any(|locked| listed(entry, &field(locked, "name"))),
            "extraction crate {entry} is missing from Cargo.lock"
        );
    }
    let mut lines: Vec<String> = packages
        .iter()
        .filter(|locked| {
            let name = field(locked, "name");
            selected.contains(&name.as_str())
                || EXTRACTION_CRATES.iter().any(|entry| listed(entry, &name))
        })
        .map(|locked| {
            format!(
                "{} {} {}",
                field(locked, "name"),
                field(locked, "version"),
                field(locked, "checksum")
            )
        })
        .collect();
    lines.sort();
    lines
}
