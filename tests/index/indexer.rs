use std::{
    fs,
    path::Path,
    sync::{Arc, atomic::AtomicBool},
};
use trellis::{
    indexer::{IndexOptions, index_workspace},
    model::*,
};
fn cancel() -> CancelFlag {
    Arc::new(AtomicBool::new(false))
}
fn run(options: &IndexOptions) -> Graph {
    index_workspace(options, &cancel(), |_| {}).unwrap()
}
fn write(root: &Path, path: &str, text: &str) {
    fs::write(root.join(path), text).unwrap();
}
fn fixture(name: &str) -> IndexOptions {
    IndexOptions::new(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/extraction")
            .join(name),
    )
}
#[test]
fn pure_fixture_and_determinism() {
    let options = fixture("fixture");
    let graph = run(&options);
    assert_eq!(graph, run(&options));
    assert_eq!(graph.stats.semantic_state, SemanticState::Unavailable);
    assert!(graph.nodes.iter().all(|n| n.id.starts_with("sid:v1:")));
    assert!(graph.calls.iter().all(|c| c.id.starts_with("occ:v2:")));
    assert!(graph.regions.iter().all(|r| r.id.starts_with("occ:v2:")));
    assert!(
        graph
            .calls
            .iter()
            .all(|c| c.provenance.semantic == SemanticState::Unavailable)
    );
    assert!(
        graph
            .nodes
            .iter()
            .all(|n| n.provenance.semantic == SemanticState::Unavailable)
    );
    assert!(
        serde_json::to_string(&graph)
            .unwrap()
            .find("candidateSymbols")
            .is_none()
    );
    assert!(
        serde_json::to_string(&graph)
            .unwrap()
            .find("callbackArguments")
            .is_none()
    );
    assert!(
        serde_json::to_string(&graph)
            .unwrap()
            .find("\"target\"")
            .is_none()
    );
    assert!(
        serde_json::to_string(&graph)
            .unwrap()
            .find("\"resolution\"")
            .is_none()
    );
}
#[test]
fn discovery_ignores_secrets_builds_and_symlinks() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, ".gitignore", "ignored.js\nignored/\n");
    for name in [
        "keep.js",
        "keep.mjs",
        "keep.cjs",
        "ignored.js",
        ".secret.js",
        ".env",
    ] {
        write(p, name, "f()");
    }
    for name in ["node_modules", "dist", "target", ".trellis", "ignored"] {
        fs::create_dir(p.join(name)).unwrap();
        write(p, &format!("{name}/hidden.js"), "f()");
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(p.join("keep.js"), p.join("linked.txt")).unwrap();
        std::os::unix::fs::symlink(p, p.join("linked-dir")).unwrap();
    }
    let g = run(&IndexOptions::new(p.to_owned()));
    assert_eq!(
        g.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(),
        ["keep.cjs", "keep.js", "keep.mjs"]
    );
}
/// A `build/` directory is captured like any other (#1651, #1653): a project may keep sources
/// there, such as the files a Cargo build script `include!`s.
#[test]
fn discovery_captures_a_build_directory() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(
        p,
        "build.rs",
        "include!(\"build/inputs.rs\");\nfn main() {}\n",
    );
    fs::create_dir(p.join("build")).unwrap();
    write(
        p,
        "build/inputs.rs",
        "const INPUTS: &[&str] = &[\"src/lib.rs\"];\n",
    );
    let g = run(&IndexOptions::new(p.to_owned()));
    assert_eq!(
        g.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(),
        ["build/inputs.rs", "build.rs"]
    );
}

/// A `build/` directory an ignore rule names is still excluded, as generated output usually is.
#[test]
fn discovery_skips_an_ignored_build_directory() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, ".gitignore", "/build/\n");
    write(p, "keep.js", "f()");
    fs::create_dir(p.join("build")).unwrap();
    write(p, "build/bundle.js", "f()");
    fs::create_dir_all(p.join("web/build")).unwrap();
    write(p, "web/.ignore", "build/\n");
    write(p, "web/build/app.js", "f()");
    let g = run(&IndexOptions::new(p.to_owned()));
    assert_eq!(
        g.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(),
        ["keep.js"]
    );
}

#[test]
fn measured_callees_are_terminal_not_targets() {
    let d = tempfile::tempdir().unwrap();
    let examples = [
        ("T.java", "class T { void go() { obj.foo(); } }", "foo"),
        ("t.js", "function go() { obj.foo(); }", "foo"),
        ("t.py", "def go():\n    obj.foo()\n", "foo"),
        ("t.rs", "fn go() { obj.foo(); }", "foo"),
    ];
    for (path, source, _) in examples {
        write(d.path(), path, source);
    }
    let graph = run(&IndexOptions::new(d.path().to_owned()));
    for (path, source, token) in examples {
        let call = graph.calls.iter().find(|c| c.path == path).unwrap();
        assert_eq!(call.callee_text.as_deref(), Some(token), "{path}");
        let r = call.callee_range.as_ref().expect("measured exact token");
        assert_eq!(&source[r.start_byte..r.end_byte], token, "{path}");
        assert!(graph.nodes.iter().any(|n| n.id == call.caller));
    }
}

#[test]
fn declaration_ids_survive_body_only_change_but_calls_are_revision_local() {
    let d = tempfile::tempdir().unwrap();
    let file = d.path().join("main.rs");
    write(d.path(), "main.rs", "fn same() { foo(); }\n");
    let first = run(&IndexOptions::new(d.path().to_owned()));
    write(d.path(), "main.rs", "fn same() { bar(); }\n");
    let second = run(&IndexOptions::new(d.path().to_owned()));
    let id = |graph: &Graph| {
        graph
            .nodes
            .iter()
            .find(|n| n.name == "same")
            .unwrap()
            .id
            .clone()
    };
    assert_eq!(id(&first), id(&second));
    assert_ne!(first.calls[0].id, second.calls[0].id);
    assert_ne!(first.files[0].hash, second.files[0].hash);
    assert_eq!(file.file_name().unwrap(), "main.rs");
}

#[test]
fn graph_ids_and_ranges_are_exact_native_artifact_projection() {
    use trellis::{indexer::index_workspace_with_native, store::topology::WorkspaceIdentity};
    let d = tempfile::tempdir().unwrap();
    for (path, source) in [
        ("T.java", "class T { void go() { obj.foo(); } }"),
        ("t.js", "function go() { obj.foo(); }"),
        ("t.py", "def go():\n    obj.foo()\n"),
        ("t.rs", "fn go() { obj.foo(); }"),
    ] {
        write(d.path(), path, source);
    }
    let identity = WorkspaceIdentity::discover(Some(d.path()), d.path()).unwrap();
    let (graph, native) = index_workspace_with_native(
        &IndexOptions::new(d.path().to_owned()),
        &identity.record_id,
        &cancel(),
        |_| {},
    )
    .unwrap();
    assert_eq!(graph.calls.len(), native.calls.len());
    assert_eq!(graph.regions.len(), native.control_regions.len());
    assert_eq!(graph.nodes.len(), native.declarations.len());
    for call in &graph.calls {
        let native_call = native.calls.iter().find(|c| c.id == call.id).unwrap();
        assert_eq!(call.caller, native_call.owner_syntax_id);
        assert_eq!(call.regions, native_call.region_ids);
        assert_eq!(call.range.start_byte, native_call.range.start);
        assert_eq!(call.range.end_byte, native_call.range.end);
        assert_eq!(call.callee_text.as_deref(), native_call.spelling.as_deref());
        assert_eq!(
            call.callee_range
                .as_ref()
                .map(|r| (r.start_byte, r.end_byte)),
            native_call.callee_range.as_ref().map(|r| (r.start, r.end))
        );
    }
    let graph_text = serde_json::to_string(&graph).unwrap();
    for forbidden in [
        "\"target\"",
        "candidateSymbols",
        "callbackArguments",
        "\"resolution\"",
    ] {
        assert!(
            !graph_text.contains(forbidden),
            "unsafe graph field: {forbidden}"
        );
    }
}

#[test]
fn native_index_does_not_read_optional_label_files() {
    let root = tempfile::tempdir().unwrap();
    write(root.path(), "main.js", "function f() {}\n");
    let before = run(&IndexOptions::new(root.path().to_owned()));
    fs::write(root.path().join("artifact.scip"), b"not a scip binary").unwrap();
    fs::write(root.path().join("manifest.json"), b"not a manifest").unwrap();
    let after = run(&IndexOptions::new(root.path().to_owned()));
    assert_eq!(before.nodes, after.nodes);
    assert!(after.nodes.iter().all(|node| node.display_label.is_none()));
}

#[test]
fn root_dependency_drift_changes_native_revision_not_stable_or_occurrence_ids() {
    use trellis::{indexer::index_workspace_with_native, store::topology::WorkspaceIdentity};
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "main.js", "function same() { foo(); }");
    let root_id = WorkspaceIdentity::discover(Some(d.path()), d.path())
        .unwrap()
        .record_id;
    let options = IndexOptions::new(d.path().to_owned());
    let (before, first) =
        index_workspace_with_native(&options, &root_id, &cancel(), |_| {}).unwrap();
    write(
        d.path(),
        "Cargo.lock",
        "changed immutable dependency selector",
    );
    let (after, second) =
        index_workspace_with_native(&options, &root_id, &cancel(), |_| {}).unwrap();
    assert_ne!(first.revision.id, second.revision.id);
    assert_eq!(before.nodes, after.nodes);
    // Decision 0003: the native producer declares no dependency input, so an unchanged
    // document keeps its occ:v2 IDs while its records move to the new containing revision.
    assert_eq!(before.calls[0].id, after.calls[0].id);
    assert_eq!(first.calls[0].id, second.calls[0].id);
    assert_eq!(*first.calls[0].revision_id, *first.revision.id);
    assert_eq!(*second.calls[0].revision_id, *second.revision.id);
    assert_eq!(before.files, after.files);
    assert!(
        after
            .calls
            .iter()
            .all(|c| c.provenance.semantic == SemanticState::Unavailable)
    );
}

#[test]
fn python_assignment_rhs_calls_remain_owned_by_enclosing_function() {
    let d = tempfile::tempdir().unwrap();
    write(
        d.path(),
        "main.py",
        "def run():\n    agent = make_agent()\n    x: annotation_call() = rhs()\n",
    );
    let graph = run(&IndexOptions::new(d.path().to_owned()));
    let function = graph.nodes.iter().find(|n| n.name == "run").unwrap();
    let variable = graph.nodes.iter().find(|n| n.name == "agent").unwrap();
    assert_eq!(variable.parent.as_deref(), Some(function.id.as_str()));
    for name in ["make_agent", "rhs"] {
        let call = graph
            .calls
            .iter()
            .find(|c| c.callee_text.as_deref() == Some(name))
            .unwrap();
        assert_eq!(
            call.caller, function.id,
            "{name} must execute in defining scope"
        );
    }
}

#[test]
fn rust_impl_and_trait_methods_keep_measured_method_kind_and_free_functions() {
    use trellis::{indexer::index_workspace_with_native, store::topology::WorkspaceIdentity};
    let d = tempfile::tempdir().unwrap();
    let source = "trait Work { fn required(&self); fn defaulted(&self) { fallback(); } }\nstruct T; impl Work for T { fn required(&self) { helper(); } }\nfn free() { helper(); }\n";
    write(d.path(), "main.rs", source);
    let identity = WorkspaceIdentity::discover(Some(d.path()), d.path()).unwrap();
    let (graph, native) = index_workspace_with_native(
        &IndexOptions::new(d.path().to_owned()),
        &identity.record_id,
        &cancel(),
        |_| {},
    )
    .unwrap();
    let methods: Vec<_> = graph
        .nodes
        .iter()
        .filter(|n| ["required", "defaulted"].contains(&n.name.as_str()))
        .collect();
    assert_eq!(methods.len(), 3);
    assert!(methods.iter().all(|node| node.kind == SymbolKind::Method));
    for node in methods {
        assert_eq!(
            native
                .declarations
                .iter()
                .find(|d| d.syntax_id == node.id)
                .unwrap()
                .kind,
            "method"
        );
        assert!(
            node.parent
                .as_ref()
                .is_some_and(|id| graph.nodes.iter().any(|n| n.id == *id))
        );
    }
    let free = graph.nodes.iter().find(|n| n.name == "free").unwrap();
    assert_eq!(free.kind, SymbolKind::Function);
    assert_eq!(
        native
            .declarations
            .iter()
            .find(|d| d.syntax_id == free.id)
            .unwrap()
            .kind,
        "function"
    );
    for name in ["fallback", "helper"] {
        assert!(
            graph
                .calls
                .iter()
                .any(|c| c.callee_text.as_deref() == Some(name))
        );
    }
}

#[test]
fn initializer_calls_keep_executable_owner_and_control_guard_in_four_languages() {
    use trellis::{indexer::index_workspace_with_native, store::topology::WorkspaceIdentity};
    let d = tempfile::tempdir().unwrap();
    for (path, source) in [
        (
            "T.java",
            "class T { void run() { if (true) { int x = rhs(); } } }",
        ),
        ("t.js", "function run() { if (true) { let x = rhs(); } }"),
        ("t.py", "def run():\n    if True:\n        x = rhs()\n"),
        ("t.rs", "fn run() { if true { let x = rhs(); } }"),
    ] {
        write(d.path(), path, source);
    }
    let identity = WorkspaceIdentity::discover(Some(d.path()), d.path()).unwrap();
    let (graph, native) = index_workspace_with_native(
        &IndexOptions::new(d.path().to_owned()),
        &identity.record_id,
        &cancel(),
        |_| {},
    )
    .unwrap();
    for path in ["T.java", "t.js", "t.py", "t.rs"] {
        let function = graph
            .nodes
            .iter()
            .find(|n| n.path == path && n.name == "run")
            .unwrap();
        let call = graph
            .calls
            .iter()
            .find(|c| c.path == path && c.callee_text.as_deref() == Some("rhs"))
            .unwrap();
        assert_eq!(
            call.caller, function.id,
            "initializer call owner for {path}"
        );
        let native_call = native.calls.iter().find(|c| c.id == call.id).unwrap();
        assert_eq!(
            native_call.owner_syntax_id, function.id,
            "native owner for {path}"
        );
        assert!(
            !native_call.region_ids.is_empty(),
            "guard region for {path}"
        );
        assert_eq!(call.regions, native_call.region_ids);
        for id in &call.regions {
            assert!(
                graph
                    .regions
                    .iter()
                    .any(|region| region.id == *id && region.owner == function.id)
            );
        }
    }
}

#[test]
fn native_null_callee_spelling_remains_explicit_json_null() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "T.java", "class T { void f() { new T(); } }");
    let graph = run(&IndexOptions::new(d.path().to_owned()));
    let call = graph.calls.iter().find(|c| c.path == "T.java").unwrap();
    assert_eq!(call.callee_text, None);
    assert_eq!(call.callee_range, None);
    let serialized = serde_json::to_value(call).unwrap();
    assert!(serialized.get("calleeText").unwrap().is_null());
    assert!(serialized.get("calleeRange").unwrap().is_null());
    let mut missing = serialized.as_object().unwrap().clone();
    missing.remove("calleeText");
    assert!(serde_json::from_value::<CallSite>(serde_json::Value::Object(missing)).is_err());
}

#[test]
fn old_lexical_callsite_fields_are_rejected_on_deserialization() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "main.js", "function f() { foo(); }");
    let call = run(&IndexOptions::new(d.path().to_owned())).calls.remove(0);
    let mut value = serde_json::to_value(&call).unwrap();
    for unsafe_field in [
        "target",
        "candidateSymbols",
        "resolution",
        "callbackArguments",
    ] {
        value
            .as_object_mut()
            .unwrap()
            .insert(unsafe_field.into(), serde_json::Value::Null);
        assert!(
            serde_json::from_value::<CallSite>(value.clone()).is_err(),
            "accepted {unsafe_field}"
        );
        value.as_object_mut().unwrap().remove(unsafe_field);
    }
}

#[test]
fn untrusted_display_metadata_never_promotes_graph_edges_or_ids() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "main.js", "function same() {} same();");
    let base = run(&IndexOptions::new(d.path().to_owned()));
    write(d.path(), "metadata.scip", "not a valid scip artifact");
    write(d.path(), "metadata.hashes", "{\"main.js\":\"forged\"}");
    let options = IndexOptions::new(d.path().to_owned());
    let with_metadata = run(&options);
    assert_eq!(base.nodes, with_metadata.nodes);
    assert_eq!(base.calls, with_metadata.calls);
    assert!(
        with_metadata
            .calls
            .iter()
            .all(|c| c.provenance.semantic == SemanticState::Unavailable)
    );
}

#[test]
fn cancellation_and_size_limits() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "large.js", "function f() { g(); }");
    let mut o = IndexOptions::new(d.path().to_owned());
    let c = Arc::new(AtomicBool::new(true));
    assert!(
        index_workspace(&o, &c, |_| {})
            .unwrap_err()
            .to_string()
            .contains("cancelled")
    );
    let c = cancel();
    assert!(
        index_workspace(&o, &c, |p| if p.phase == "scan" {
            c.store(true, std::sync::atomic::Ordering::Relaxed)
        })
        .is_err()
    );
    // A source over the cap is skipped with a diagnostic, not a failed index (#576).
    o.max_file_bytes = 2;
    let graph = run(&o);
    assert_eq!(graph.files.len(), 1);
    assert!(graph.calls.is_empty());
    assert!(
        graph.diagnostics.iter().any(
            |d| d.path.as_deref() == Some("large.js") && d.message.contains("--max-file-bytes")
        )
    );
}
#[test]
fn nested_calls_have_unique_ids_and_parse_errors_are_visible() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "nested.js", "factory()(); new (factory())();\n");
    write(d.path(), "broken.js", "function broken( {\n");
    let g = run(&IndexOptions::new(d.path().to_owned()));
    let ids: std::collections::BTreeSet<_> = g.calls.iter().map(|c| &c.id).collect();
    assert_eq!(ids.len(), g.calls.len());
    assert_eq!(g.calls.len(), 4);
    assert_eq!(g.stats.parse_error_files, 1);
    assert!(g.diagnostics.iter().any(|d| d.code == "parse-error"));
}
#[cfg(unix)]
#[test]
fn direct_symlink_artifacts_and_config_are_never_read() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, "main.js", "f();");
    write(p, "index.scip", "captured optional metadata");
    let o = IndexOptions::new(p.to_owned());
    std::os::unix::fs::symlink(p.join("main.js"), p.join("package.json")).unwrap();
    assert!(index_workspace(&o, &cancel(), |_| {}).is_err());
    fs::remove_file(p.join("package.json")).unwrap();
    let before = run(&o);
    std::os::unix::fs::symlink(p.join("index.scip"), p.join("linked.scip")).unwrap();
    assert_eq!(run(&o), before);
}

#[test]
fn java_python_discovery_respects_ignored_environments_and_source_symlinks() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    // `build/` is excluded only by an ignore rule (#1651), as a Gradle project ignores it.
    write(p, ".gitignore", "venv/\ngenerated/\nbuild/\n");
    write(
        p,
        "Example.java",
        "class Example { void run() { work(); } }",
    );
    write(p, "example.py", "def run():\n    work()\n");
    for dir in [
        ".venv",
        "venv",
        "generated",
        "build",
        "target",
        "node_modules",
    ] {
        fs::create_dir(p.join(dir)).unwrap();
        write(p, &format!("{dir}/Ignored.java"), "class Ignored {}");
        write(p, &format!("{dir}/ignored.py"), "def ignored(): pass");
    }
    // A symlinked source is skipped, as an ignored one is (#1601).
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(p.join("example.py"), p.join("link.py")).unwrap();
        std::os::unix::fs::symlink(p.join("Example.java"), p.join("Link.java")).unwrap();
    }
    let g = run(&IndexOptions::new(p.to_owned()));
    assert_eq!(
        g.files
            .iter()
            .map(|f| (f.path.as_str(), f.language.as_str()))
            .collect::<Vec<_>>(),
        [("Example.java", "java"), ("example.py", "python")]
    );
}

/// #1601: a symlink is never a source, whatever it points to. The walk skips each one as it
/// skips an ignored path, and the checkout indexes exactly as it does without the links: a
/// link to a file in the checkout (as in Effect-TS/effect), to a directory (named like a
/// source, or not), to a file outside the checkout, and to nothing.
#[cfg(unix)]
#[test]
fn source_symlinks_are_skipped_and_the_rest_of_the_checkout_indexes() {
    use std::os::unix::fs::symlink;
    let d = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let p = d.path();
    for dir in ["sql/test", "cluster/test/fixtures"] {
        fs::create_dir_all(p.join(dir)).unwrap();
    }
    write(
        p,
        "sql/test/utils.ts",
        "export function utils() { return helper(); }\n",
    );
    write(p, "sql/test/helper.py", "def helper():\n    pass\n");
    write(
        outside.path(),
        "escaped.ts",
        "export function escaped() {}\n",
    );
    let options = IndexOptions::new(p.to_owned());
    let without_links = run(&options);
    symlink(
        "../../../sql/test/utils.ts",
        p.join("cluster/test/fixtures/utils.ts"),
    )
    .unwrap();
    symlink("sql", p.join("linked-dir")).unwrap();
    symlink("sql", p.join("linked-dir.ts")).unwrap();
    symlink(outside.path().join("escaped.ts"), p.join("escaped.ts")).unwrap();
    symlink("missing.py", p.join("dangling.py")).unwrap();
    let with_links = run(&options);
    assert_eq!(
        with_links
            .files
            .iter()
            .map(|f| f.path.as_str())
            .collect::<Vec<_>>(),
        ["sql/test/helper.py", "sql/test/utils.ts"]
    );
    assert_eq!(with_links, without_links);
}

#[test]
fn conventional_java_source_packages_are_not_confused_with_build_outputs() {
    let d = tempfile::tempdir().unwrap();
    // Gradle's output directories, ignored as a Gradle project ignores them: `build/` is
    // excluded only by an ignore rule (#1651), while a Java package named `build` is not.
    fs::write(d.path().join(".gitignore"), "/build/\n/module/build/\n").unwrap();
    for path in [
        "buildSrc/src/main/java/com/example/build/BuildPlugin.java",
        "src/test/java/com/example/target/TargetTest.java",
        "module/src/testFixtures/java/com/example/dist/Fixture.java",
        "build/generated/src/main/java/com/example/Generated.java",
        "module/build/generated/Generated.java",
    ] {
        let file = d.path().join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, "class Example { void run() { work(); } }").unwrap();
    }
    let g = run(&IndexOptions::new(d.path().to_owned()));
    assert_eq!(
        g.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(),
        [
            "buildSrc/src/main/java/com/example/build/BuildPlugin.java",
            "module/src/testFixtures/java/com/example/dist/Fixture.java",
            "src/test/java/com/example/target/TargetTest.java",
        ]
    );
}

#[test]
fn capture_rejects_cutoff_source_and_directory_inventory_drift() {
    for scenario in [
        "write",
        "add",
        "delete",
        "rename",
        "add-dir",
        "delete-dir",
        "config",
        "ignore",
        "same-size-mtime",
    ] {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        write(root, "main.js", "f();");
        fs::create_dir(root.join("visited")).unwrap();
        write(root, "visited/other.py", "pass\n");
        let err = index_workspace(&IndexOptions::new(root.to_owned()), &cancel(), |p| {
            if p.phase != "parse" || p.completed != 1 {
                return;
            }
            match scenario {
                "write" => write(root, "main.js", "g();"),
                "add" => write(root, "new.py", "pass"),
                "delete" => fs::remove_file(root.join("main.js")).unwrap(),
                "rename" => fs::rename(root.join("main.js"), root.join("renamed.js")).unwrap(),
                "add-dir" => fs::create_dir(root.join("another")).unwrap(),
                "delete-dir" => {
                    fs::remove_file(root.join("visited/other.py")).unwrap();
                    fs::remove_dir(root.join("visited")).unwrap();
                }
                "config" => write(root, "package.json", "{}"),
                "ignore" => write(root, "visited/.ignore", "*.js\n"),
                "same-size-mtime" => {
                    use std::os::unix::fs::MetadataExt;
                    let path = root.join("main.js");
                    let before = fs::metadata(&path).unwrap();
                    write(root, "main.js", "g();");
                    let times = [
                        libc::timespec {
                            tv_sec: before.atime(),
                            tv_nsec: before.atime_nsec(),
                        },
                        libc::timespec {
                            tv_sec: before.mtime(),
                            tv_nsec: before.mtime_nsec(),
                        },
                    ];
                    use std::os::unix::ffi::OsStrExt;
                    let name = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
                    assert_eq!(
                        unsafe {
                            libc::utimensat(libc::AT_FDCWD, name.as_ptr(), times.as_ptr(), 0)
                        },
                        0
                    );
                    assert_eq!(fs::metadata(path).unwrap().mtime(), before.mtime());
                }
                _ => unreachable!(),
            }
        })
        .unwrap_err();
        assert!(err.to_string().contains("drift"), "{scenario}: {err:#}");
    }
}

#[test]
fn capture_rejects_absent_present_and_cancellation_but_accepts_empty_root() {
    let d = tempfile::tempdir().unwrap();
    let empty = run(&IndexOptions::new(d.path().to_owned()));
    assert!(empty.files.is_empty());
    for initially_present in [false, true] {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        write(root, "main.js", "f();");
        if initially_present {
            write(root, "Cargo.toml", "[package]\n");
        }
        let error = index_workspace(&IndexOptions::new(root.to_owned()), &cancel(), |p| {
            if p.phase == "parse" {
                if initially_present {
                    fs::remove_file(root.join("Cargo.toml")).unwrap();
                } else {
                    write(root, "Cargo.toml", "[package]\n");
                }
            }
        })
        .unwrap_err();
        assert!(error.to_string().contains("drift"), "{error:#}");
    }
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "main.js", "f();");
    let flag = cancel();
    let error = index_workspace(&IndexOptions::new(d.path().to_owned()), &flag, |p| {
        if p.phase == "parse" {
            flag.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    })
    .unwrap_err();
    assert!(error.to_string().contains("cancelled"), "{error:#}");
}

#[test]
fn nonregular_sources_publish_as_unread_with_a_diagnostic() {
    use trellis::{
        index_coordinator::reconcile_workspace, indexer::index_workspace_with_capture, store::Store,
    };
    let (send, receive) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("workspace");
        fs::create_dir(&root).unwrap();
        write(&root, "regular.js", "function kept() {}\n");
        let fifo = root.join("blocked.js");
        let name = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let options = IndexOptions::new(root.clone());
        let cancel = cancel();
        let (_, capture) = index_workspace_with_capture(&options, &cancel, |_| {}).unwrap();
        assert_eq!(capture.source_operations["blocked.js"].opens, 0);

        let store = Store::open_for_tests(&temp.path().join("state"), &root).unwrap();
        let (_, _owner) = reconcile_workspace(&store, &options, &cancel, |_| {}).unwrap();
        let status = store.status().unwrap();
        assert!(status.diagnostics.iter().any(|d| {
            d.code == "source-input-not-regular" && d.path.as_deref() == Some("blocked.js")
        }));
        assert_eq!(
            store.source("regular.js").unwrap().unwrap().text,
            "function kept() {}\n"
        );
        let partial = store
            .evidence_response()
            .unwrap()
            .metrics_at(&Default::default(), &mut || Ok(()))
            .unwrap()
            .partial_files;
        assert_eq!(partial.len(), 1);
        assert_eq!(partial[0].path, "blocked.js");
        assert_eq!(partial[0].reason, "non_regular");
        fs::remove_file(&fifo).unwrap();
        write(&root, "blocked.js", "function recovered() {}\n");
        let recovered = index_workspace_with_capture(&options, &cancel, |_| {})
            .unwrap()
            .1;
        assert_eq!(recovered.source_operations["blocked.js"].opens, 1);
        assert!(
            recovered
                .files
                .iter()
                .any(|f| { f.path == "blocked.js" && f.text == "function recovered() {}\n" })
        );
        send.send(()).unwrap();
    });
    match receive.recv_timeout(std::time::Duration::from_secs(60)) {
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => panic!("index blocked on a FIFO source"),
        _ => worker.join().unwrap(),
    }
}

#[cfg(unix)]
#[test]
fn symlinked_ignore_files_leave_rules_unapplied_and_publish_located_diagnostics() {
    use trellis::{index_coordinator::reconcile_workspace, store::Store};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("workspace");
    fs::create_dir(&root).unwrap();
    write(&root, "root.js", "function root() {}\n");
    fs::create_dir(root.join("nested")).unwrap();
    write(&root, "nested/child.js", "function child() {}\n");
    write(&root, "also-excluded.js", "function excluded() {}\n");
    write(&root, ".ignore", "also-excluded.js\n");
    for (relative, rule) in [
        (".gitignore", "root.js\n"),
        ("nested/.ignore", "child.js\n"),
    ] {
        let target = temp.path().join(relative.replace('/', "-"));
        fs::write(&target, rule).unwrap();
        std::os::unix::fs::symlink(target, root.join(relative)).unwrap();
    }

    fs::create_dir(root.join("nested/.gitignore")).unwrap();
    let store = Store::open_for_tests(&temp.path().join("state"), &root).unwrap();
    let options = IndexOptions::new(root);
    let (_, _owner) = reconcile_workspace(&store, &options, &cancel(), |_| {}).unwrap();
    let status = serde_json::to_value(store.status().unwrap()).unwrap();
    let paths: Vec<_> = status["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["code"] == "ignore-file-not-regular")
        .map(|d| d["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, [".gitignore", "nested/.gitignore", "nested/.ignore"]);
    assert!(store.source("root.js").unwrap().is_some());
    assert!(store.source("nested/child.js").unwrap().is_some());
    assert!(store.source("also-excluded.js").unwrap().is_none());
}

#[test]
fn stable_capture_counts_one_open_read_hash_per_source_and_verifies_unchanged() {
    use trellis::capture::{Capture, SourceOperations};
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "one.js", "f();");
    write(d.path(), "two.py", "def f(): pass\n");
    let cancel = cancel();
    let capture =
        Capture::admit(&IndexOptions::new(d.path().to_owned()), &cancel, &|_| {}).unwrap();
    assert_eq!(capture.source_operations.len(), 2);
    for operations in capture.source_operations.values() {
        assert_eq!(
            *operations,
            SourceOperations {
                opens: 1,
                complete_reads: 1,
                hashes: 1
            }
        );
    }
    capture.verify(&cancel).unwrap();
    assert_eq!(run(&IndexOptions::new(d.path().to_owned())).files.len(), 2);
}

#[test]
fn declared_inputs_and_root_refuse_cutoff_drift() {
    for scenario in ["root", "root-replaced", "toolchain", "config", "ignore"] {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        write(root, "main.js", "f();");
        write(root, "rust-toolchain", "stable\n");
        write(root, "package.json", "{}\n");
        write(root, ".ignore", "*.tmp\n");
        let options = IndexOptions::new(root.to_owned());
        let moved = root.with_extension("moved");
        let error = index_workspace(&options, &cancel(), |progress| {
            if progress.phase != "parse" {
                return;
            }
            match scenario {
                "root" => fs::rename(root, &moved).unwrap(),
                "root-replaced" => {
                    fs::rename(root, &moved).unwrap();
                    fs::create_dir(root).unwrap();
                }
                "toolchain" => write(root, "rust-toolchain", "nightly\n"),
                "config" => write(root, "package.json", "[]\n"),
                "ignore" => write(root, ".ignore", "*.log\n"),
                _ => unreachable!(),
            }
        })
        .unwrap_err();
        if scenario == "root" {
            fs::rename(&moved, root).unwrap();
        }
        if scenario == "root-replaced" {
            fs::remove_dir(root).unwrap();
            fs::rename(&moved, root).unwrap();
        }
        assert!(error.to_string().contains("drift"), "{scenario}: {error:#}");
    }
}

#[test]
fn four_language_noncallable_native_declarations_keep_exact_kind_and_are_not_executable() {
    use trellis::{indexer::index_workspace_with_native, store::topology::WorkspaceIdentity};
    let d = tempfile::tempdir().unwrap();
    let samples = [
        (
            "main.js",
            "class Js { field = 1; method(arg) { const local = arg; return local; } }\nfunction jsFun(arg) { return arg; }\n",
        ),
        (
            "Main.java",
            "class JavaThing { int field; void method(int arg) { int local = arg; } }\n",
        ),
        (
            "main.py",
            "class PythonThing:\n    field = 1\n    def method(self, arg):\n        local = arg\n        return local\n",
        ),
        (
            "main.rs",
            "type Alias = u32;\nstruct RustThing { field: Alias }\nfn rust_fun(arg: Alias) { let local = arg; }\nenum RustKind { Unit, Pair(u8) }\ntrait RustTrait { type Assoc; }\n",
        ),
    ];
    for (path, text) in samples {
        write(d.path(), path, text);
    }
    let root_id = WorkspaceIdentity::discover(Some(d.path()), d.path())
        .unwrap()
        .record_id;
    let (graph, native) = index_workspace_with_native(
        &IndexOptions::new(d.path().to_owned()),
        &root_id,
        &cancel(),
        |_| {},
    )
    .unwrap();
    assert_eq!(
        graph.nodes.len(),
        native.declarations.len(),
        "native declarations must remain visible"
    );
    for declaration in &native.declarations {
        let node = graph
            .nodes
            .iter()
            .find(|n| n.id == declaration.syntax_id)
            .unwrap();
        let source = graph.files.iter().find(|f| f.path == node.path).unwrap();
        assert_eq!(
            (node.range.start_byte, node.range.end_byte),
            (declaration.range.start, declaration.range.end)
        );
        assert_eq!(
            &source.text[node.range.start_byte..node.range.end_byte],
            &source.text[declaration.range.start..declaration.range.end]
        );
        let expected = match declaration.kind.as_str() {
            "module" | "namespace" => SymbolKind::Module,
            "type" | "implementation" => SymbolKind::Class,
            "function" | "anonymousFunction" => SymbolKind::Function,
            "method" | "constructor" => SymbolKind::Method,
            "field" => SymbolKind::Field,
            "variable" => SymbolKind::Variable,
            "parameter" => SymbolKind::Parameter,
            "typeParameter" => SymbolKind::TypeParameter,
            "alias" => SymbolKind::Alias,
            "variant" => SymbolKind::Variant,
            other => panic!("unexpected native declaration kind: {other}"),
        };
        assert_eq!(node.kind, expected, "{} {}", node.path, node.name);
        assert_eq!(node.provenance.semantic, SemanticState::Unavailable);
    }
    // These are witnessed #22 declarations, not names inferred from the graph.
    for (path, expected) in [
        (
            "main.js",
            &[
                ("field", SymbolKind::Field),
                ("local", SymbolKind::Variable),
                ("method", SymbolKind::Method),
            ][..],
        ),
        (
            "Main.java",
            &[
                ("field", SymbolKind::Field),
                ("arg", SymbolKind::Parameter),
                ("local", SymbolKind::Variable),
            ],
        ),
        (
            "main.py",
            &[
                ("field", SymbolKind::Variable),
                ("local", SymbolKind::Variable),
                ("method", SymbolKind::Function),
            ],
        ),
        (
            "main.rs",
            // #1234: an enum variant is a graph `variant`; a trait associated type an `alias`.
            &[
                ("Alias", SymbolKind::Alias),
                ("field", SymbolKind::Field),
                ("arg", SymbolKind::Parameter),
                ("Unit", SymbolKind::Variant),
                ("Pair", SymbolKind::Variant),
                ("Assoc", SymbolKind::Alias),
            ],
        ),
    ] {
        for &(name, kind) in expected {
            let declaration = native
                .declarations
                .iter()
                .find(|d| d.document.path == path && d.name.as_deref() == Some(name))
                .unwrap();
            let node = graph
                .nodes
                .iter()
                .find(|n| n.id == declaration.syntax_id)
                .unwrap();
            assert_eq!(node.kind, kind, "{path} {name}");
        }
        assert!(
            graph
                .nodes
                .iter()
                .any(|n| n.path == path
                    && matches!(n.kind, SymbolKind::Function | SymbolKind::Method)),
            "{path}: real callable"
        );
    }
    let state = tempfile::tempdir().unwrap();
    let store = trellis::store::Store::open_for_tests(state.path(), d.path()).unwrap();
    let (pin, _session) = trellis::index_coordinator::reconcile_workspace(
        &store,
        &IndexOptions::new(d.path().to_owned()),
        &cancel(),
        |_| {},
    )
    .unwrap();
    assert_eq!(
        store.graph().unwrap(),
        graph,
        "published graph must match captured source"
    );
    let saved = store.graph().unwrap();
    assert_eq!(saved.nodes, graph.nodes);
    assert_eq!(saved.calls, graph.calls);
    for (path, text) in samples {
        let methods = store.methods_at(path, Some(pin)).unwrap().unwrap();
        let items = methods["items"].as_array().unwrap();
        let expected: Vec<_> = graph
            .nodes
            .iter()
            .filter(|n| {
                n.path == path && matches!(n.kind, SymbolKind::Function | SymbolKind::Method)
            })
            .collect();
        assert_eq!(items.len(), expected.len(), "{path}");
        let files = store.files_at(Some(pin), 0, 100).unwrap();
        let file = files["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["path"] == path)
            .unwrap();
        assert_eq!(file["methodCount"], expected.len());
        for n in graph.nodes.iter().filter(|n| {
            n.path == path
                && matches!(
                    n.kind,
                    SymbolKind::Field
                        | SymbolKind::Variable
                        | SymbolKind::Parameter
                        | SymbolKind::Alias
                        | SymbolKind::TypeParameter
                        | SymbolKind::Variant
                )
        }) {
            assert_eq!(store.symbol(&n.id).unwrap().unwrap().kind, n.kind);
            assert!(
                store
                    .symbols(&n.name, 150)
                    .unwrap()
                    .iter()
                    .any(|candidate| candidate.id == n.id && candidate.kind == n.kind)
            );
            assert!(
                !items.iter().any(|item| item["symbol"]["id"] == n.id),
                "{path}: {} is not a method",
                n.name
            );
            assert!(
                store.sequence_at(&n.id, pin, false).is_err(),
                "{path}: {} is not executable",
                n.name
            );
        }
        assert_eq!(store.source(path).unwrap().unwrap().text, text);
    }
}

#[test]
fn admitted_body_edit_measures_only_changed_document_not_unrelated_lookup_owners() {
    use trellis::{
        capture::Capture,
        index_coordinator::IndexJobCoordinator,
        indexer::{CapturedChange, index_workspace_bundle, measure_captured_change},
        store::topology::WorkspaceIdentity,
    };
    let d = tempfile::tempdir().unwrap();
    write(
        d.path(),
        "a.js",
        "function f(){ if (ready()) { return 10; } return 0; }\n",
    );
    // An unrelated pre-existing unresolved/ambiguous lookup cannot force fallback.
    write(
        d.path(),
        "z.js",
        "function bad(){ missing(); missing(); }\n",
    );
    let options = IndexOptions::new(d.path().to_owned());
    let first = Capture::admit(&options, &cancel(), &|_| {}).unwrap();
    write(
        d.path(),
        "a.js",
        "function f(){ if (ready()) { return 20; } return 0; }\n",
    );
    let second = Capture::admit(&options, &cancel(), &|_| {}).unwrap();
    assert_eq!(
        first.files[0].text.as_bytes(),
        b"function f(){ if (ready()) { return 10; } return 0; }\n"
    );
    assert_eq!(
        second.files[0].text.as_bytes(),
        b"function f(){ if (ready()) { return 20; } return 0; }\n"
    );
    let choice = measure_captured_change(&first, &second);
    let root = d.path().canonicalize().unwrap();
    let root_id = WorkspaceIdentity::discover(Some(&root), &root)
        .unwrap()
        .record_id;
    let mut measured = vec![];
    let stage = IndexJobCoordinator::staged_capture_measurement(
        &first,
        &second,
        &root,
        &root_id,
        &cancel(),
        |key| measured.push(key.path.clone()),
    )
    .unwrap();
    assert_eq!(stage.decision, choice);
    let selected = stage.selected.unwrap();
    assert_eq!(
        choice,
        CapturedChange::DocumentLocal {
            path: "a.js".into()
        }
    );
    assert_eq!(measured, ["a.js"]); // callback ran only AFTER real native extract succeeded
    let mut rejected = vec![];
    assert!(
        IndexJobCoordinator::staged_capture_measurement(
            &first,
            &second,
            &root,
            "incorrect-root-id",
            &cancel(),
            |key| rejected.push(key.path.clone()),
        )
        .is_err()
    );
    assert!(
        rejected.is_empty(),
        "failed native authentication cannot report assembly"
    );
    assert_eq!(first.files[1], second.files[1]);
    assert!(
        selected
            .declarations
            .iter()
            .any(|row| row.name.as_deref() == Some("f"))
    );
    assert!(!selected.calls.is_empty());
    assert!(!selected.control_regions.is_empty());
    assert!(selected.calls.iter().all(|row| row.document.path == "a.js"));
    assert!(selected.calls.iter().all(|row| {
        selected
            .declarations
            .iter()
            .any(|owner| owner.syntax_id == row.owner_syntax_id)
    }));
    assert!(
        selected
            .declarations
            .iter()
            .all(|row| row.document.path == "a.js")
    );
    let (_graph, full, _separate_capture) =
        index_workspace_bundle(&options, &root_id, &cancel(), |_| {}).unwrap();
    assert_eq!(selected.producer, full.producer);
    assert_eq!(selected.source_set, full.source_set);
    assert_eq!(selected.revision, full.revision);
    assert_eq!(
        selected.document,
        *full
            .revision
            .documents
            .iter()
            .find(|row| row.key.path == "a.js")
            .unwrap()
    );
    assert_eq!(
        selected.coverage,
        *full
            .coverage
            .iter()
            .find(|row| row.document_path == "a.js")
            .unwrap()
    );
    assert_eq!(
        selected.provenance,
        *full
            .provenance
            .iter()
            .find(|row| row.document.path == "a.js")
            .unwrap()
    );
    assert_eq!(
        selected.declarations,
        full.declarations
            .iter()
            .filter(|row| row.document.path == "a.js")
            .cloned()
            .collect::<Vec<_>>()
    );
    assert_eq!(
        selected.calls,
        full.calls
            .iter()
            .filter(|row| row.document.path == "a.js")
            .cloned()
            .collect::<Vec<_>>()
    );
    assert_eq!(
        selected.control_regions,
        full.control_regions
            .iter()
            .filter(|row| row.document.path == "a.js")
            .cloned()
            .collect::<Vec<_>>()
    );
    let selected_bytes = serde_json::to_vec(&(
        &selected.revision,
        &selected.document,
        &selected.coverage,
        &selected.provenance,
        &selected.declarations,
        &selected.calls,
        &selected.control_regions,
    ))
    .unwrap();
    let oracle_bytes = serde_json::to_vec(&(
        &full.revision,
        full.revision
            .documents
            .iter()
            .find(|row| row.key.path == "a.js")
            .unwrap(),
        full.coverage
            .iter()
            .find(|row| row.document_path == "a.js")
            .unwrap(),
        full.provenance
            .iter()
            .find(|row| row.document.path == "a.js")
            .unwrap(),
        full.declarations
            .iter()
            .filter(|row| row.document.path == "a.js")
            .collect::<Vec<_>>(),
        full.calls
            .iter()
            .filter(|row| row.document.path == "a.js")
            .collect::<Vec<_>>(),
        full.control_regions
            .iter()
            .filter(|row| row.document.path == "a.js")
            .collect::<Vec<_>>(),
    ))
    .unwrap();
    assert_eq!(
        selected_bytes, oracle_bytes,
        "selected native bytes differ from the full captured oracle"
    );
    assert_eq!(
        measured,
        ["a.js"],
        "the separate full oracle is not a stage observation"
    );
}

#[test]
fn captured_classifier_falls_back_on_each_unproved_surface_effect() {
    use trellis::{
        capture::Capture,
        indexer::{CapturedChange, measure_captured_change},
    };
    let samples = [
        ("function f(){ return 1; }\n", "function g(){ return 1; }\n"), // declaration
        (
            "function f(){ return 1; }\n",
            "function f(){ const x=1; return x; }\n",
        ), // scope
        (
            "function f(){ return 1; }\n",
            "import {x} from './x.js'; function f(){ return 1; }\n",
        ), // import
        (
            "export function f(){ return 1; }\n",
            "export {f}; function f(){ return 1; }\n",
        ), // re-export
        (
            "function f(){ return old(); }\n",
            "function f(){ return newer(); }\n",
        ), // lookup observation
        (
            "function f(){ return 1; }\n",
            "function f(){ return (1; }\n",
        ), // parse error
    ];
    for (old, new) in samples {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "a.js", old);
        let options = IndexOptions::new(d.path().to_owned());
        let before = Capture::admit(&options, &cancel(), &|_| {}).unwrap();
        write(d.path(), "a.js", new);
        let after = Capture::admit(&options, &cancel(), &|_| {}).unwrap();
        assert!(
            matches!(
                measure_captured_change(&before, &after),
                CapturedChange::FullNative { .. }
            ),
            "{old:?} -> {new:?}"
        );
    }
    let d = tempfile::tempdir().unwrap();
    write(
        d.path(),
        "a.java",
        "class A extends Base { int f(){ return 1; } }\n",
    );
    let options = IndexOptions::new(d.path().to_owned());
    let before = Capture::admit(&options, &cancel(), &|_| {}).unwrap();
    write(
        d.path(),
        "a.java",
        "class A extends Other { int f(){ return 1; } }\n",
    );
    let after = Capture::admit(&options, &cancel(), &|_| {}).unwrap();
    assert!(matches!(
        measure_captured_change(&before, &after),
        CapturedChange::FullNative { .. }
    ));
    for transition in ["add", "delete", "rename"] {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "a.js", "function f(){ return 1; }\n");
        if transition == "delete" || transition == "rename" {
            write(d.path(), "b.js", "function b(){}\n");
        }
        let options = IndexOptions::new(d.path().to_owned());
        let before = Capture::admit(&options, &cancel(), &|_| {}).unwrap();
        match transition {
            "add" => write(d.path(), "b.js", "function b(){}\n"),
            "delete" => fs::remove_file(d.path().join("b.js")).unwrap(),
            _ => fs::rename(d.path().join("b.js"), d.path().join("c.js")).unwrap(),
        }
        let after = Capture::admit(&options, &cancel(), &|_| {}).unwrap();
        assert_eq!(
            measure_captured_change(&before, &after),
            CapturedChange::FullNative {
                reason: "source inventory changed (add/delete/rename)"
            },
            "{transition}"
        );
    }
}

#[test]
fn full_reuse_fingerprint_authenticates_bytes_admission_producer_coverage_owner_and_projection() {
    use trellis::{
        indexer::{index_workspace_bundle, measure_document_fingerprint},
        store::topology::WorkspaceIdentity,
    };
    let d = tempfile::tempdir().unwrap();
    let path = "main.js";
    write(d.path(), path, "function f(){ return 10; }\n");
    let options = IndexOptions::new(d.path().to_owned());
    let root_id = WorkspaceIdentity::discover(Some(d.path()), d.path())
        .unwrap()
        .record_id;
    let (graph, native, capture) =
        index_workspace_bundle(&options, &root_id, &cancel(), |_| {}).unwrap();
    let fingerprint =
        measure_document_fingerprint(&capture, &native, &graph, path, &options).unwrap();
    assert!(fingerprint.reusable_projection(&fingerprint));
    let mut changed_coverage = native.clone();
    changed_coverage.coverage[0].state = "partial".into();
    let coverage =
        measure_document_fingerprint(&capture, &changed_coverage, &graph, path, &options).unwrap();
    assert!(!fingerprint.reusable_native(&coverage));
    let mut changed_owner = native.clone();
    changed_owner.declarations[0].key.kind = "field".into();
    let owner =
        measure_document_fingerprint(&capture, &changed_owner, &graph, path, &options).unwrap();
    assert!(!fingerprint.reusable_native(&owner));
    let mut changed_graph = graph.clone();
    changed_graph.nodes[0].display_label = Some("untrusted display only".into());
    let projection =
        measure_document_fingerprint(&capture, &native, &changed_graph, path, &options).unwrap();
    assert!(fingerprint.reusable_native(&projection));
    assert!(!fingerprint.reusable_projection(&projection));
    let mut changed_admission = options.clone();
    changed_admission.max_file_bytes += 1;
    let (admission_graph, admission_native, admission_capture) =
        index_workspace_bundle(&changed_admission, &root_id, &cancel(), |_| {}).unwrap();
    let admission = measure_document_fingerprint(
        &admission_capture,
        &admission_native,
        &admission_graph,
        path,
        &changed_admission,
    )
    .unwrap();
    assert!(!fingerprint.reusable_native(&admission));
    write(d.path(), path, "function f(){ return 20; }\n");
    let (changed_graph, changed_native, changed_capture) =
        index_workspace_bundle(&options, &root_id, &cancel(), |_| {}).unwrap();
    let changed = measure_document_fingerprint(
        &changed_capture,
        &changed_native,
        &changed_graph,
        path,
        &options,
    )
    .unwrap();
    assert!(!fingerprint.reusable_native(&changed));
    assert!(!fingerprint.reusable_projection(&changed));
    assert_eq!(
        changed_capture.files[0].text.as_bytes(),
        b"function f(){ return 20; }\n"
    );
}

#[test]
fn watcher_coalesces_renames_and_retains_signals_until_verified_ack() {
    use notify::{
        Event, EventKind,
        event::{ModifyKind, RenameMode},
    };
    use trellis::watch::WatchSignals;
    let root = tempfile::tempdir().unwrap();
    let mut watcher = WatchSignals::new(root.path().to_owned());
    if !watcher.watching() {
        assert!(watcher.degraded());
        assert!(watcher.drain().full);
        return; // Platform has no watcher: mandatory full scans remain active.
    }
    // The rest drives synthetic ingress only. Do not let a live notify
    // callback race the exact generations being acknowledged (#1208).
    watcher.disable_native_watcher_for_tests();
    let takeover = watcher.drain();
    assert!(takeover.full);
    assert!(
        watcher.acknowledge(&takeover),
        "the takeover was not acknowledged: pending {:?}",
        watcher.drain()
    );
    let rename = Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::Both)))
        .add_path(root.path().join("old.js"))
        .add_path(root.path().join("new.js"));
    watcher.observe_event(&rename);
    let batch = watcher.drain();
    assert!(batch.paths.contains(std::path::Path::new("old.js")));
    assert!(batch.paths.contains(std::path::Path::new("new.js")));
    watcher.observe_event(&Event::new(EventKind::Any));
    assert!(
        !watcher.acknowledge(&batch),
        "a stale capture cannot clear a newer event"
    );
    let pending = watcher.drain();
    assert!(pending.full);
    assert!(
        watcher.acknowledge(&pending),
        "the full batch was not acknowledged: pending {:?}",
        watcher.drain()
    );
    let after = watcher.drain();
    assert!(!after.full, "ingress after the acknowledgement: {after:?}");
}

#[test]
fn watcher_promotes_ignore_unknown_and_bulk_changes_to_full_inventory() {
    use notify::{Event, EventKind, event::ModifyKind};
    use trellis::watch::WatchSignals;
    let root = tempfile::tempdir().unwrap();
    let mut watcher = WatchSignals::new(root.path().to_owned());
    if !watcher.watching() {
        return;
    }
    // The rest drives synthetic ingress only. Do not let a live notify
    // callback race the exact generations being acknowledged (#1208).
    watcher.disable_native_watcher_for_tests();
    let first = watcher.drain();
    assert!(
        watcher.acknowledge(&first),
        "the takeover was not acknowledged: pending {:?}",
        watcher.drain()
    );
    watcher.observe_event(
        &Event::new(EventKind::Modify(ModifyKind::Any))
            .add_path(root.path().join("nested/.ignore")),
    );
    assert!(watcher.drain().full);
    let first = watcher.drain();
    assert!(
        watcher.acknowledge(&first),
        "the .ignore batch was not acknowledged: pending {:?}",
        watcher.drain()
    );
    for n in 0..257 {
        watcher.observe_event(
            &Event::new(EventKind::Modify(ModifyKind::Any))
                .add_path(root.path().join(format!("src/{n}.js"))),
        );
    }
    assert!(watcher.drain().full);
}

#[test]
fn explicit_unchanged_capture_freshly_hashes_every_source() {
    use trellis::{
        capture::Capture,
        indexer::{CapturedChange, measure_captured_change},
    };
    let root = tempfile::tempdir().unwrap();
    write(root.path(), "one.js", "f();");
    write(root.path(), "two.rs", "fn f() {}\n");
    let options = IndexOptions::new(root.path().to_owned());
    let first = Capture::admit(&options, &cancel(), &|_| {}).unwrap();
    let second = Capture::admit(&options, &cancel(), &|_| {}).unwrap();
    assert_eq!(
        measure_captured_change(&first, &second),
        CapturedChange::Unchanged
    );
    for operations in second.source_operations.values() {
        assert_eq!(operations.hashes, 1);
        assert_eq!(operations.complete_reads, 1);
    }
}

#[test]
fn watcher_registration_failure_keeps_full_inventory_active() {
    use trellis::watch::WatchSignals;
    let root = tempfile::tempdir().unwrap();
    let mut watcher = WatchSignals::new(root.path().join("missing-root"));
    assert!(watcher.degraded());
    assert!(!watcher.watching());
    let batch = watcher.drain();
    assert!(batch.full);
    assert!(watcher.acknowledge(&batch));
    assert!(
        watcher.drain().full,
        "degraded scans cannot rely on missing events"
    );
}

#[test]
fn watcher_callback_filters_capture_read_access_without_rediscovering_work() {
    use notify::{
        Event, EventKind,
        event::{AccessKind, AccessMode},
    };
    use trellis::watch::WatchSignals;
    let root = tempfile::tempdir().unwrap();
    write(root.path(), "source.js", "f();");
    // Isolate ingress filtering from delayed native events for the fixture writes.
    let mut watcher = WatchSignals::synthetic_for_tests(root.path().to_owned());
    let initial = watcher.drain();
    assert!(watcher.acknowledge(&initial));
    let before = watcher.drain();
    let _captured_bytes = fs::read(root.path().join("source.js")).unwrap();
    for kind in [
        EventKind::Access(AccessKind::Open(AccessMode::Any)),
        EventKind::Access(AccessKind::Open(AccessMode::Read)),
        EventKind::Access(AccessKind::Read),
        EventKind::Access(AccessKind::Close(AccessMode::Read)),
    ] {
        // Uses exactly the same bounded ingress as the installed notify callback.
        watcher.submit_event(Ok(Event::new(kind).add_path(root.path().join("source.js"))));
    }
    let after = watcher.drain();
    assert_eq!(after, before);
    assert!(!after.full);
    assert!(watcher.next_deadline().is_none());
    assert!(watcher.acknowledge(&after));
    watcher.submit_event(Ok(Event::new(EventKind::Access(AccessKind::Close(
        AccessMode::Write,
    )))
    .add_path(root.path().join("source.js"))));
    assert!(watcher.drain().full || !watcher.drain().paths.is_empty());
}

#[test]
fn watcher_bounded_callback_overflow_and_runtime_error_force_full() {
    use notify::{Event, EventKind, event::ModifyKind};
    use trellis::watch::WatchSignals;
    let root = tempfile::tempdir().unwrap();
    write(root.path(), "source.js", "f();");
    let mut watcher = WatchSignals::synthetic_for_tests(root.path().to_owned());
    let initial = watcher.drain();
    assert!(watcher.acknowledge(&initial));
    for _ in 0..1025 {
        watcher
            .submit_event(Ok(Event::new(EventKind::Modify(ModifyKind::Any))
                .add_path(root.path().join("source.js"))));
    }
    let overflow = watcher.drain();
    assert!(overflow.full, "dropped callback requires full inventory");
    assert!(watcher.acknowledge(&overflow));
    watcher.submit_event(Err(notify::Error::generic("backend lost events")));
    // A bounded drain may still have earlier queued events after overflow.
    let mut failed = watcher.drain();
    for _ in 0..4 {
        if watcher.degraded() {
            break;
        }
        failed = watcher.drain();
    }
    assert!(failed.full);
    assert!(watcher.degraded());
    assert!(watcher.acknowledge(&failed));
    assert!(watcher.drain().full);
}

#[test]
fn watcher_has_quiet_and_absolute_deadlines_without_blocking_drain() {
    use notify::{Event, EventKind, event::ModifyKind};
    use std::time::{Duration, Instant};
    use trellis::watch::WatchSignals;
    let root = tempfile::tempdir().unwrap();
    write(root.path(), "source.js", "f();");
    let mut watcher = WatchSignals::synthetic_for_tests(root.path().to_owned());
    let initial = watcher.drain();
    assert!(watcher.acknowledge(&initial));
    for attempt in 0..50 {
        let event =
            Event::new(EventKind::Modify(ModifyKind::Any)).add_path(root.path().join("source.js"));
        watcher.observe_event(&event);
        // The absolute bound runs from the first signal, which is no later
        // than this. A slow burst on a loaded host then hits that bound.
        let start = Instant::now();
        for _ in 1..257 {
            watcher.observe_event(&event);
        }
        let batch = watcher.drain();
        assert!(
            !batch.full,
            "synthetic burst became full on iteration {attempt}: {batch:?}"
        );
        let deadline = watcher.next_deadline().unwrap();
        assert!(deadline <= start + Duration::from_millis(250));
        assert!(!watcher.batch_ready_at(deadline - Duration::from_nanos(1)));
        assert!(watcher.batch_ready_at(deadline));
        assert!(watcher.acknowledge(&batch));
    }
}

#[test]
fn watcher_queued_burst_on_one_path_stays_partial_until_ack() {
    use notify::{Event, EventKind, event::ModifyKind};
    use trellis::watch::WatchSignals;
    let root = tempfile::tempdir().unwrap();
    write(root.path(), "source.js", "f();");
    let mut watcher = WatchSignals::synthetic_for_tests(root.path().to_owned());
    let initial = watcher.drain();
    assert!(watcher.acknowledge(&initial));
    for attempt in 0..50 {
        for _ in 0..257 {
            watcher.submit_event(Ok(Event::new(EventKind::Modify(ModifyKind::Any))
                .add_path(root.path().join("source.js"))));
        }
        let batch = watcher.drain();
        assert!(
            !batch.full,
            "a queued duplicate path became full on iteration {attempt}: {batch:?}"
        );
        assert!(watcher.acknowledge(&batch));
    }
}

#[test]
fn failed_capture_does_not_ack_relevant_input_cutoff_or_absent_input() {
    use notify::{Event, EventKind, event::ModifyKind};
    use trellis::{capture::Capture, watch::WatchSignals};
    for absent_at_admission in [false, true] {
        let root = tempfile::tempdir().unwrap();
        write(root.path(), "source.js", "f();");
        if !absent_at_admission {
            write(root.path(), "Cargo.toml", "abc");
        }
        let mut watcher = WatchSignals::new(root.path().to_owned());
        // Synthetic ingress only: the OS can report the writes above after the
        // acknowledgement below, racing its exact generation (#1208).
        watcher.disable_native_watcher_for_tests();
        let initial = watcher.drain();
        assert!(
            watcher.acknowledge(&initial),
            "the initial inventory was not acknowledged: pending {:?}",
            watcher.drain()
        );
        let capture = Capture::admit(
            &IndexOptions::new(root.path().to_owned()),
            &cancel(),
            &|_| {},
        )
        .unwrap();
        if absent_at_admission {
            write(root.path(), "Cargo.toml", "abc");
        } else {
            write(root.path(), "Cargo.toml", "xyz");
        }
        watcher.observe_event(
            &Event::new(EventKind::Modify(ModifyKind::Any))
                .add_path(root.path().join("Cargo.toml")),
        );
        let dirty = watcher.drain();
        assert!(dirty.full);
        let error = capture.verify(&cancel()).unwrap_err();
        assert!(error.to_string().contains("drift"), "{error:#}");
        // No publication happened; the leader must not call acknowledge.
        let pending = watcher.drain();
        assert!(pending.full);
        assert!(pending.generation >= dirty.generation);
        assert!(pending.paths.contains(Path::new("Cargo.toml")));
    }
}
