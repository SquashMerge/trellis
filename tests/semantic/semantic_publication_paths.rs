#![cfg(feature = "test-support")]
use serde_json::json;
use std::{
    collections::BTreeMap,
    fs,
    sync::{Arc, atomic::AtomicBool},
};
use trellis::{
    indexer::{IndexOptions, index_workspace_bundle},
    native_evidence as n, native_ids, semantic_evidence as s,
    store::Store,
};

fn native_components(
    root: &std::path::Path,
    executable_hash: &str,
    max_file_bytes: u64,
) -> (
    serde_json::Value,
    Vec<serde_json::Value>,
    Vec<serde_json::Value>,
) {
    const INPUTS: [&str; 36] = [
        "package.json",
        "tsconfig.json",
        "jsconfig.json",
        "package-lock.json",
        "yarn.lock",
        "pnpm-lock.yaml",
        "bun.lock",
        "bun.lockb",
        "Cargo.toml",
        "Cargo.lock",
        "pom.xml",
        "build.gradle",
        "build.gradle.kts",
        "settings.gradle",
        "settings.gradle.kts",
        "gradle.properties",
        "pyproject.toml",
        "requirements.txt",
        "uv.lock",
        "poetry.lock",
        "Pipfile",
        "Pipfile.lock",
        "pnpm-workspace.yaml",
        "setup.cfg",
        "pyrightconfig.json",
        "lsif-java.json",
        "pyrefly.toml",
        ".pyrefly.toml",
        "mypy.ini",
        "pytest.ini",
        ".pytest.ini",
        "pytest.toml",
        ".pytest.toml",
        "tox.ini",
        "rust-toolchain",
        "rust-toolchain.toml",
    ];
    let entry = |name: &str| match fs::read(root.join(name)) {
        Ok(bytes) => {
            json!({"path":name,"type":"present","bytes":hex::encode(&bytes),"byteLength":bytes.len()})
        }
        Err(_) => json!({"path":name,"type":"absent"}),
    };
    let dependencies = INPUTS[..34]
        .iter()
        .map(|name| entry(name))
        .collect::<Vec<_>>();
    let mut config = dependencies.clone();
    config.extend(INPUTS[34..].iter().map(|name| entry(name)));
    config.push(json!({"nativeAdmission":{"maxFileBytes":max_file_bytes}}));
    // Only present ignore files are config inputs (#1327).
    for name in [".gitignore", ".ignore"] {
        if root.join(name).is_file() {
            config.push(entry(name));
        }
    }
    let toolchain = json!({"nativeExecutable":executable_hash,"rootRustToolchain":entry(INPUTS[34]),"rootRustToolchainToml":entry(INPUTS[35])});
    (toolchain, config, dependencies)
}

fn evidence_for(
    native: &n::Artifact,
    root: &std::path::Path,
    path: &str,
) -> (s::SemanticPublication, s::CapturedComponents) {
    let h = |bytes: &[u8]| native_ids::digest(b"", bytes);
    let (toolchain, config, dependency) =
        native_components(root, &native.producer.executable_hash, 2 * 1024 * 1024);
    let document = native
        .revision
        .documents
        .iter()
        .find(|d| d.key.path == path)
        .unwrap();
    let producer = s::Producer {
        id: "semantic.synthetic".into(),
        version: "v1".into(),
        executable_hash: h(b"exe"),
        kind: s::SemanticKind::Semantic,
        languages: vec![s::Language::Rust],
        position_encoding: s::PositionEncoding::Utf8,
    };
    let basis = s::SemanticBasis {
        producer_id: producer.id.clone(),
        producer_version: producer.version.clone(),
        producer_hash: producer.executable_hash.clone(),
        artifact_hash: h(b"artifact"),
        language: s::Language::Rust,
        source_set_id: document.key.source_set_id.clone(),
        revision_id: native.revision.id.clone(),
        source_manifest_hash: h(&native_ids::canonical(&json!(
            native
                .revision
                .documents
                .iter()
                .map(|d| json!({"document":d.key,"contentHash":d.content_hash}))
                .collect::<Vec<_>>()
        ))),
        toolchain_hash: native.revision.toolchain_hash.clone(),
        config_hash: native.revision.config_hash.clone(),
        dependency_hash: native.revision.dependency_hash.clone(),
        lookup_dependencies: vec!["hello".into()],
    };
    let declarations = native
        .declarations
        .iter()
        .filter(|d| *d.document == document.key)
        .collect::<Vec<_>>();
    let declaration = declarations
        .iter()
        .find(|d| d.name.as_deref() == Some("hello") && d.name_range.is_some())
        .unwrap();
    let target = s::Target::Internal {
        syntax_id: declaration.syntax_id.clone(),
        document: document.key.clone(),
        revision_id: native.revision.id.clone(),
    };
    let external = s::Target::External {
        symbol: s::SymbolKey {
            scheme: s::SymbolScheme::Scip,
            symbol: "outside".into(),
            scope: s::SymbolScope::Global,
            document: None,
        },
    };
    let key = s::SymbolKey {
        scheme: s::SymbolScheme::Scip,
        symbol: format!("pkg {path} hello"),
        scope: s::SymbolScope::Global,
        document: None,
    };
    let join = s::Join {
        anchor: s::MeasuredAnchor {
            document: document.key.clone(),
            revision_id: native.revision.id.clone(),
            content_hash: document.content_hash.clone(),
            range: declaration.name_range.clone().unwrap(),
            kind: s::JoinKind::DeclarationName,
        },
        status: s::JoinStatus::Exact,
        candidate_ids: vec![declaration.syntax_id.clone()],
        diagnostic: None,
    };
    let proof = |id: &str, kind| s::Provenance {
        id: format!("{path}:{id}"),
        producer_id: producer.id.clone(),
        document: document.key.clone(),
        revision_id: native.revision.id.clone(),
        content_hash: document.content_hash.clone(),
        evidence_kind: kind,
        basis: Some(basis.clone()),
        freshness: s::Freshness::Fresh,
        derived_from: None,
    };
    let call = native
        .calls
        .iter()
        .find(|call| {
            *call.document == document.key
                && call.callee_range.is_some()
                && call.spelling.as_deref() == Some("hello")
        })
        .unwrap();
    let call_join = s::Join {
        anchor: s::MeasuredAnchor {
            document: document.key.clone(),
            revision_id: native.revision.id.clone(),
            content_hash: document.content_hash.clone(),
            range: call.callee_range.clone().unwrap(),
            kind: s::JoinKind::Callee,
        },
        status: s::JoinStatus::Exact,
        candidate_ids: vec![call.id.clone()],
        diagnostic: None,
    };
    let candidate = native
        .references
        .iter()
        .find(|r| *r.document == document.key && Some(&r.range) == declaration.name_range.as_ref())
        .unwrap();
    let reference = s::Reference {
        id: candidate.id.clone(),
        owner_syntax_id: candidate.owner_syntax_id.clone(),
        ordinal: candidate.ordinal,
        document: (*candidate.document).clone(),
        revision_id: candidate.revision_id.to_string(),
        range: candidate.range.clone(),
        spelling: candidate.spelling.clone(),
        lookup_key: candidate.lookup_key.clone(),
        site: s::ReferenceSite::Declaration,
        roles: vec![s::Role::Definition],
        resolution: s::Resolution::Resolved,
        declared_target: Some(target.clone()),
        candidates: vec![],
        provenance_id: format!("{path}:reference"),
        syntax: None,
    };
    let call_binding = s::CallBinding {
        call_id: Some(call.id.clone()),
        join: call_join,
        resolution: s::Resolution::Ambiguous,
        declared_target: None,
        candidates: vec![target.clone(), external.clone()],
        dispatch: s::Dispatch::Virtual,
        possible_dispatch: vec![target.clone(), external.clone()],
        possible_dispatch_complete: false,
        stale_target: None,
        provenance_id: format!("{path}:call"),
    };
    let semantic = s::SemanticPublication {
        producers: vec![producer.clone()],
        coverage: vec![s::Coverage {
            producer_id: producer.id.clone(),
            language: s::Language::Rust,
            source_set_id: document.key.source_set_id.clone(),
            document_path: document.key.path.clone(),
            revision_id: native.revision.id.clone(),
            requested: true,
            selected: true,
            state: s::CoverageState::Complete,
            supported_roles: vec![s::Role::Definition, s::Role::Call, s::Role::Type],
            observed_roles: vec![s::Role::Definition, s::Role::Call, s::Role::Type],
            diagnostic: None,
            reasons: None,
        }],
        provenance: vec![
            proof("bind", s::EvidenceKind::DeclarationBinding),
            proof("rel", s::EvidenceKind::TypeRelationship),
            proof("reference", s::EvidenceKind::SemanticReference),
            proof("call", s::EvidenceKind::SemanticReference),
        ],
        symbols: vec![s::Symbol {
            key: key.clone(),
            display_name: Some("hello".into()),
            declarations: vec![target.clone(), external.clone()],
            provenance_id: format!("{path}:bind"),
        }],
        declaration_bindings: vec![s::DeclarationBinding {
            syntax_id: Some(declaration.syntax_id.clone()),
            symbols: vec![key],
            join,
            provenance_id: format!("{path}:bind"),
        }],
        references: vec![reference],
        call_bindings: vec![call_binding],
        type_relationships: vec![s::TypeRelationship {
            kind: s::RelationshipKind::Overrides,
            source: target,
            target: external,
            provenance_id: format!("{path}:rel"),
        }],
    };
    let captured = s::CapturedComponents {
        producer_executables: BTreeMap::from([(producer.id.clone(), b"exe".to_vec())]),
        artifacts: BTreeMap::from([(
            (producer.id.clone(), native_ids::digest(b"", b"artifact")),
            b"artifact".to_vec(),
        )]),
        sources: native
            .revision
            .documents
            .iter()
            .map(|d| (d.key.clone(), fs::read(root.join(&d.key.path)).unwrap()))
            .collect(),
        captured_revision: native.revision.clone(),
        native_toolchain: toolchain.clone(),
        native_config: config.clone(),
        native_dependencies: dependency.clone(),
        requested_producers: vec![producer],
        toolchain: native_ids::canonical(&toolchain),
        config: native_ids::canonical(&json!(config)),
        dependency: native_ids::canonical(&json!(dependency)),
        native_extraction_components: BTreeMap::new(),
    };
    (semantic, captured)
}

fn evidence(
    native: &n::Artifact,
    root: &std::path::Path,
) -> (s::SemanticPublication, s::CapturedComponents) {
    evidence_for(native, root, "hello.rs")
}

fn setup() -> (
    tempfile::TempDir,
    tempfile::TempDir,
    Store,
    Arc<AtomicBool>,
    IndexOptions,
) {
    let state = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("hello.rs"), "fn hello() { hello(); }\n").unwrap();
    let store = Store::open_for_tests(state.path(), root.path()).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let options = IndexOptions::new(root.path().to_owned());
    (state, root, store, cancel, options)
}

#[test]
fn streamed_semantics_publish_at_owning_pin_and_failed_transaction_preserves_head() {
    let (_state, root, store, cancel, options) = setup();
    let (graph, native, capture) =
        index_workspace_bundle(&options, store.root_id(), &cancel, |_| {}).unwrap();
    let (semantic, captured) = evidence(&native, root.path());
    let leader = store.publication_for_tests().unwrap();
    let first = store
        .publish_native_semantic(
            &graph,
            &capture,
            &native,
            &semantic,
            &captured,
            &leader,
            store.index_baseline().unwrap(),
            &cancel,
        )
        .unwrap();
    let prior = store.semantic_at(first).unwrap();
    let next_capture = trellis::capture::Capture::admit(&options, &cancel, &|_| {}).unwrap();
    let (next, next_components) = evidence(&native, root.path());
    let error = store
        .publish_stream_semantic_for_tests(
            &options,
            &next_capture,
            &next,
            &next_components,
            &leader,
            &cancel,
            true,
        )
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("injected semantic stream failure"),
        "{error:#}"
    );
    assert_eq!(store.status().unwrap().revision, first);
    assert_eq!(store.semantic_at(first).unwrap(), prior);
    let fresh_capture = trellis::capture::Capture::admit(&options, &cancel, &|_| {}).unwrap();
    let second = store
        .publish_stream_semantic_for_tests(
            &options,
            &fresh_capture,
            &next,
            &next_components,
            &leader,
            &cancel,
            false,
        )
        .unwrap();
    assert_ne!(first, second);
    let current = store.semantic_at(second).unwrap();
    assert_eq!(current.references, semantic.references);
    assert_eq!(current.call_bindings, semantic.call_bindings);
    assert_eq!(current.coverage, semantic.coverage);
    assert_eq!(store.semantic_at(first).unwrap(), prior);
}

#[test]
fn selective_semantics_share_native_transaction_and_reject_bad_join() {
    let (_state, root, store, cancel, options) = setup();
    let (graph, native, capture) =
        index_workspace_bundle(&options, store.root_id(), &cancel, |_| {}).unwrap();
    let (semantic, captured) = evidence(&native, root.path());
    let leader = store.publication_for_tests().unwrap();
    let first = store
        .publish_native(
            &graph,
            &capture,
            &native,
            &leader,
            store.index_baseline().unwrap(),
            &cancel,
        )
        .unwrap();
    let error = store
        .publish_selective_semantic_for_tests(
            &graph, &capture, &native, &semantic, &captured, &leader, &cancel, true,
        )
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("injected semantic selective failure"),
        "{error:#}"
    );
    assert_eq!(store.status().unwrap().revision, first);
    assert!(store.semantic_at(first).unwrap().coverage.is_empty());
    let second = store
        .publish_selective_semantic_for_tests(
            &graph, &capture, &native, &semantic, &captured, &leader, &cancel, false,
        )
        .unwrap();
    assert_eq!(
        store.semantic_at(second).unwrap().references,
        semantic.references
    );
    let mut false_join = semantic.clone();
    false_join.declaration_bindings[0].join.status = s::JoinStatus::Ambiguous;
    false_join.declaration_bindings[0].join.diagnostic = Some("claimed ambiguity".into());
    let error = store
        .publish_selective_semantic_for_tests(
            &graph,
            &capture,
            &native,
            &false_join,
            &captured,
            &leader,
            &cancel,
            false,
        )
        .unwrap_err();
    assert!(error.to_string().contains("join"), "{error:#}");
    assert_eq!(store.status().unwrap().revision, second);
    assert_eq!(
        store.semantic_at(second).unwrap().references,
        semantic.references
    );
}

/// #1247: the Architecture read builds a basis's provenance fields once, and every anchor of
/// that basis holds the same shared copy. The proof metadata bound still charges every row one
/// metadata row plus its basis's lookup dependency rows, as when each row read its own: two
/// call bindings of one basis with one lookup dependency fit 4 rows and no fewer, and the
/// second binding trips the bound at the same row as before.
#[test]
fn architecture_anchors_of_one_basis_share_metadata_within_the_same_bound() {
    let (_state, root, store, cancel, options) = setup();
    fs::write(
        root.path().join("hello.rs"),
        "fn hello() { hello(); hello(); }\n",
    )
    .unwrap();
    let (graph, native, capture) =
        index_workspace_bundle(&options, store.root_id(), &cancel, |_| {}).unwrap();
    let (mut semantic, captured) = evidence(&native, root.path());
    // Bind the second call the way the fixture binds the first, under a proof of its own.
    let second_call = native
        .calls
        .iter()
        .filter(|call| call.spelling.as_deref() == Some("hello") && call.callee_range.is_some())
        .nth(1)
        .unwrap();
    let mut proof = semantic.provenance.last().unwrap().clone();
    proof.id = "hello.rs:call2".into();
    semantic.provenance.push(proof);
    let mut binding = semantic.call_bindings[0].clone();
    binding.call_id = Some(second_call.id.clone());
    binding.join.anchor.range = second_call.callee_range.clone().unwrap();
    binding.join.candidate_ids = vec![second_call.id.clone()];
    binding.provenance_id = "hello.rs:call2".into();
    semantic.call_bindings.push(binding);
    let leader = store.publication_for_tests().unwrap();
    store
        .publish_native_semantic(
            &graph,
            &capture,
            &native,
            &semantic,
            &captured,
            &leader,
            store.index_baseline().unwrap(),
            &cancel,
        )
        .unwrap();

    let documents = store.architecture_semantic_for_tests(usize::MAX).unwrap();
    let anchors = &documents
        .iter()
        .find(|(path, _)| path == "hello.rs")
        .unwrap()
        .1
        .anchors;
    assert_eq!(anchors.len(), 2, "{anchors:?}");
    let (first, second) = (&anchors[0], &anchors[1]);
    assert_ne!(first.provenance_id, second.provenance_id);
    assert!(first.metadata.shares_basis_with(&second.metadata));
    assert_ne!(first.metadata.get("evidenceKind"), None);
    assert_eq!(
        second.metadata.get("basis").unwrap()["lookupDependencies"],
        json!(["hello"])
    );
    assert_eq!(
        second.metadata.get("freshness").as_deref(),
        Some(&json!("fresh"))
    );

    let bound = |limit: usize| {
        store
            .architecture_semantic_for_tests(limit)
            .err()
            .map(|error| format!("{error:#}"))
    };
    assert_eq!(bound(4), None);
    // The second binding's dependency, charged from its basis's shared fields.
    assert_eq!(
        bound(3).as_deref(),
        Some("bounded_work: architecture lookup dependencies")
    );
    // The second binding's own metadata row.
    assert_eq!(
        bound(2).as_deref(),
        Some("bounded_work: architecture proof metadata")
    );
    // The first binding's dependency, read with its basis.
    assert_eq!(
        bound(1).as_deref(),
        Some("bounded_work: architecture lookup dependencies")
    );
}

/// #1301: read B in its own transaction reads the semantic rows the one read reads, and the
/// core computed from them is the same.
#[test]
fn the_split_architecture_read_reads_the_rows_of_one_read() {
    let (_state, root, store, cancel, options) = setup();
    let (graph, native, capture) =
        index_workspace_bundle(&options, store.root_id(), &cancel, |_| {}).unwrap();
    let (semantic, captured) = evidence(&native, root.path());
    let leader = store.publication_for_tests().unwrap();
    store
        .publish_native_semantic(
            &graph,
            &capture,
            &native,
            &semantic,
            &captured,
            &leader,
            store.index_baseline().unwrap(),
            &cancel,
        )
        .unwrap();

    let [(one_semantic, one_core), (split_semantic, split_core)] =
        store.architecture_split_reads_for_tests().unwrap();
    let (_, hello) = one_semantic
        .iter()
        .find(|(path, _)| path == "hello.rs")
        .unwrap();
    assert!(hello.contains("SemanticAnchor"), "{hello}");
    assert_eq!(one_semantic, split_semantic);
    assert_eq!(one_core, split_core);
    assert_ne!(one_core["references"]["producers"], json!({}));
}

#[test]
fn private_stage_admits_typed_evidence_without_changing_live_head() {
    let (_state, root, store, cancel, options) = setup();
    let (graph, native, capture) =
        index_workspace_bundle(&options, store.root_id(), &cancel, |_| {}).unwrap();
    let (semantic, captured) = evidence(&native, root.path());
    let leader = store.publication_for_tests().unwrap();
    let head = store
        .publish_native_semantic(
            &graph,
            &capture,
            &native,
            &semantic,
            &captured,
            &leader,
            store.index_baseline().unwrap(),
            &cancel,
        )
        .unwrap();
    let live = store.semantic_at(head).unwrap();
    drop(leader);
    let stage_capture = trellis::capture::Capture::admit(&options, &cancel, &|_| {}).unwrap();
    let error = store
        .publish_private_stage_semantic_for_tests(
            &options,
            &stage_capture,
            &semantic,
            &captured,
            &cancel,
            true,
        )
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("injected semantic stage failure"),
        "{error:#}"
    );
    assert_eq!(store.index_baseline().unwrap(), head);
    let next_capture = trellis::capture::Capture::admit(&options, &cancel, &|_| {}).unwrap();
    let observation = store
        .publish_private_stage_semantic_for_tests(
            &options,
            &next_capture,
            &semantic,
            &captured,
            &cancel,
            false,
        )
        .unwrap();
    let staged_pin = observation.pin;
    let staged = observation.semantic;
    let staged_revision = observation.native_revision;
    let staged_declarations = observation.declarations;
    let staged_calls = observation.calls;
    assert_ne!(staged_pin.index_generation, head.index_generation);
    assert_eq!(staged_pin.index_revision, 1);
    assert_eq!(staged_revision, native.revision);
    let binding = &staged.declaration_bindings[0];
    let candidate = &binding.join.candidate_ids[0];
    let declaration = staged_declarations
        .iter()
        .find(|declaration| &declaration.syntax_id == candidate)
        .unwrap();
    assert_eq!(*declaration.document, binding.join.anchor.document);
    assert_eq!(*declaration.revision_id, *staged_revision.id);
    assert_eq!(
        declaration.name_range.as_ref(),
        Some(&binding.join.anchor.range)
    );
    let reference = &staged.references[0];
    let native_candidate = native
        .references
        .iter()
        .find(|candidate| candidate.id == reference.id)
        .unwrap();
    assert_eq!(reference.owner_syntax_id, native_candidate.owner_syntax_id);
    assert_ne!(reference.owner_syntax_id, declaration.syntax_id);
    assert_eq!(reference.document, *declaration.document);
    assert_eq!(reference.revision_id, staged_revision.id);
    let expected_target = s::Target::Internal {
        syntax_id: declaration.syntax_id.clone(),
        document: (*declaration.document).clone(),
        revision_id: staged_revision.id.clone(),
    };
    assert_eq!(reference.declared_target.as_ref(), Some(&expected_target));
    let call_binding = &staged.call_bindings[0];
    let call = staged_calls
        .iter()
        .find(|call| Some(&call.id) == call_binding.call_id.as_ref())
        .unwrap();
    assert_eq!(*call.document, call_binding.join.anchor.document);
    assert_eq!(*call.revision_id, *staged_revision.id);
    assert_eq!(
        call.callee_range.as_ref(),
        Some(&call_binding.join.anchor.range)
    );
    assert_eq!(call_binding.join.candidate_ids, vec![call.id.clone()]);
    assert!(call_binding.candidates.contains(&expected_target));
    assert_eq!(staged.coverage, semantic.coverage);
    assert_eq!(staged.provenance, semantic.provenance);
    assert_eq!(staged.references, semantic.references);
    assert_eq!(staged.call_bindings, semantic.call_bindings);
    assert_eq!(staged.declaration_bindings, semantic.declaration_bindings);
    assert_eq!(staged.type_relationships, semantic.type_relationships);
    assert_eq!(store.index_baseline().unwrap(), head);
    assert_eq!(store.semantic_at(head).unwrap(), live);
}

#[test]
fn changed_local_semantics_bind_new_revision_and_keep_old_pin_isolated() {
    let (state, root, store, cancel, options) = setup();
    fs::write(
        root.path().join("other.rs"),
        "fn hello() { hello(); opaque!(hidden); }\n",
    )
    .unwrap();
    fs::write(
        root.path().join("changed.rs"),
        "fn hello() { hello(); } fn before() -> i32 { 1 }\n",
    )
    .unwrap();
    fs::write(
        root.path().join("hello.rs"),
        "fn hello() { hello(); } fn number() -> i32 { 1 }\n",
    )
    .unwrap();
    let (graph, native, capture) =
        index_workspace_bundle(&options, store.root_id(), &cancel, |_| {}).unwrap();
    let (mut semantic, captured) = evidence(&native, root.path());
    assert!(!native.references.is_empty());
    assert!(native.capability_reports.iter().any(|report| {
        report.document.path == "other.rs"
            && report.families.iter().any(|family| !family.gaps.is_empty())
    }));
    let assert_native_families = |pin, measured: &n::Artifact| {
        for report in &measured.capability_reports {
            assert_eq!(
                store
                    .native_capability_report_at(pin, &report.document)
                    .unwrap()
                    .as_ref(),
                Some(report)
            );
        }
        for declaration in &measured.declarations {
            assert_eq!(
                store
                    .native_references_at(pin, &declaration.syntax_id)
                    .unwrap(),
                measured
                    .references
                    .iter()
                    .filter(|reference| reference.owner_syntax_id == declaration.syntax_id)
                    .cloned()
                    .collect::<Vec<_>>()
            );
        }
    };
    for path in ["changed.rs", "other.rs"] {
        let (other, _) = evidence_for(&native, root.path(), path);
        semantic.coverage.extend(other.coverage);
        semantic.provenance.extend(other.provenance);
        semantic.symbols.extend(other.symbols);
        semantic
            .declaration_bindings
            .extend(other.declaration_bindings);
        semantic.references.extend(other.references);
        semantic.call_bindings.extend(other.call_bindings);
        semantic.type_relationships.extend(other.type_relationships);
    }
    let leader = store.publication_for_tests().unwrap();
    let first = store
        .publish_native_semantic(
            &graph,
            &capture,
            &native,
            &semantic,
            &captured,
            &leader,
            store.index_baseline().unwrap(),
            &cancel,
        )
        .unwrap();
    let identity =
        trellis::store::topology::WorkspaceIdentity::discover(Some(root.path()), root.path())
            .unwrap();
    let unchanged_ids = |pin: trellis::model::IndexPin| -> (i64, i64) {
        let db = rusqlite::Connection::open(
            state
                .path()
                .join("cache/indexes")
                .join(&identity.root_key)
                .join("index.db"),
        )
        .unwrap();
        db.query_row(
            "SELECT vid,gid FROM revision_documents WHERE revision_id=?1 AND path='other.rs'",
            [format!(
                "pin:v1:{}:{}",
                pin.index_generation, pin.index_revision
            )],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap()
    };
    assert_native_families(first, &native);
    let old_unchanged_ids = unchanged_ids(first);
    let old_semantic = serde_json::to_value(store.semantic_at(first).unwrap()).unwrap();
    let old_graph = store.graph_at(Some(first)).unwrap();
    let old_changed_source = store
        .source_at("changed.rs", Some(first))
        .unwrap()
        .unwrap()
        .1;
    fs::write(
        root.path().join("hello.rs"),
        "fn hello() { hello(); hello(); } fn number(value: i32) -> i32 { value }\n",
    )
    .unwrap();
    fs::write(
        root.path().join("changed.rs"),
        "pub fn hello() { hello(); } fn renamed(value: i32) -> i32 { value }\n",
    )
    .unwrap();
    let (new_graph, new_native, _) =
        index_workspace_bundle(&options, store.root_id(), &cancel, |_| {}).unwrap();
    let new_capture = trellis::capture::Capture::admit(&options, &cancel, &|_| {}).unwrap();
    assert_ne!(native.revision.id, new_native.revision.id);
    let (mut new_semantic, new_components) = evidence(&new_native, root.path());
    for path in ["changed.rs", "other.rs"] {
        let (reused, _) = evidence_for(&new_native, root.path(), path);
        new_semantic.coverage.extend(reused.coverage);
        new_semantic.provenance.extend(reused.provenance);
        new_semantic.symbols.extend(reused.symbols);
        new_semantic
            .declaration_bindings
            .extend(reused.declaration_bindings);
        new_semantic.references.extend(reused.references);
        new_semantic.call_bindings.extend(reused.call_bindings);
        new_semantic
            .type_relationships
            .extend(reused.type_relationships);
    }
    let err = store
        .publish_local_semantic_for_tests(
            &options,
            &new_capture,
            &new_semantic,
            &new_components,
            &leader,
            &cancel,
            true,
        )
        .unwrap_err();
    assert!(
        err.to_string().contains("injected semantic local failure"),
        "{err:#}"
    );
    assert_eq!(store.status().unwrap().revision, first);
    assert_eq!(store.graph_at(Some(first)).unwrap(), old_graph);
    assert_eq!(
        serde_json::to_value(store.semantic_at(first).unwrap()).unwrap(),
        old_semantic
    );
    assert_eq!(
        store.semantic_at(first).unwrap().references,
        semantic.references
    );
    let retry_capture = trellis::capture::Capture::admit(&options, &cancel, &|_| {}).unwrap();
    let second = store
        .publish_local_semantic_for_tests(
            &options,
            &retry_capture,
            &new_semantic,
            &new_components,
            &leader,
            &cancel,
            false,
        )
        .unwrap();
    assert_ne!(first, second);
    assert_eq!(unchanged_ids(second), old_unchanged_ids);
    assert_native_families(second, &new_native);
    assert_native_families(first, &native);
    assert_eq!(
        store.semantic_at(first).unwrap().references,
        semantic.references
    );
    assert_eq!(
        store.semantic_at(second).unwrap().references,
        new_semantic.references
    );
    let current = store.semantic_at(second).unwrap();
    assert_eq!(current.coverage.len(), 3);
    assert!(
        current
            .coverage
            .iter()
            .all(|c| c.revision_id == new_native.revision.id)
    );
    assert_eq!(
        current.declaration_bindings,
        new_semantic.declaration_bindings
    );
    assert_eq!(current.call_bindings, new_semantic.call_bindings);
    assert_eq!(current.type_relationships, new_semantic.type_relationships);
    assert_eq!(current.provenance, new_semantic.provenance);
    let previous = store.semantic_at(first).unwrap();
    assert_eq!(previous.declaration_bindings, semantic.declaration_bindings);
    assert_eq!(previous.call_bindings, semantic.call_bindings);
    assert_eq!(previous.type_relationships, semantic.type_relationships);
    assert_ne!(
        current.references[0].revision_id,
        previous.references[0].revision_id
    );
    assert!(
        current
            .references
            .iter()
            .any(|r| r.document.path == "other.rs")
    );
    assert!(
        previous
            .references
            .iter()
            .any(|r| r.document.path == "other.rs")
    );
    let old_other = native
        .revision
        .documents
        .iter()
        .find(|d| d.key.path == "other.rs")
        .unwrap();
    let new_other = new_native
        .revision
        .documents
        .iter()
        .find(|d| d.key.path == "other.rs")
        .unwrap();
    assert_eq!(old_other.content_hash, new_other.content_hash);
    assert_eq!(
        previous
            .references
            .iter()
            .find(|r| r.document.path == "other.rs")
            .unwrap()
            .id,
        current
            .references
            .iter()
            .find(|r| r.document.path == "other.rs")
            .unwrap()
            .id
    );
    assert_eq!(store.graph_at(Some(first)).unwrap(), old_graph);
    assert_eq!(
        serde_json::to_value(store.semantic_at(first).unwrap()).unwrap(),
        old_semantic
    );
    assert_eq!(
        store
            .source_at("changed.rs", Some(first))
            .unwrap()
            .unwrap()
            .1,
        old_changed_source
    );
    assert_eq!(store.graph_at(Some(second)).unwrap(), new_graph);
    assert!(
        current
            .coverage
            .iter()
            .any(|coverage| coverage.document_path == "changed.rs")
    );
    assert_ne!(
        new_graph
            .files
            .iter()
            .find(|f| f.path == "hello.rs")
            .unwrap()
            .hash,
        graph
            .files
            .iter()
            .find(|f| f.path == "hello.rs")
            .unwrap()
            .hash
    );
}

#[test]
fn streamed_new_native_revision_omits_old_facts_and_keeps_producers_separate() {
    let (_state, root, store, cancel, options) = setup();
    let (graph, native, capture) =
        index_workspace_bundle(&options, store.root_id(), &cancel, |_| {}).unwrap();
    let (mut semantic, mut captured) = evidence(&native, root.path());
    let mut other = semantic.producers[0].clone();
    other.id = "semantic.other".into();
    semantic.producers.push(other.clone());
    let mut not_requested = semantic.coverage[0].clone();
    not_requested.producer_id = other.id.clone();
    not_requested.requested = false;
    not_requested.selected = false;
    not_requested.state = s::CoverageState::NotRequested;
    not_requested.supported_roles.clear();
    not_requested.observed_roles.clear();
    semantic.coverage.push(not_requested);
    captured
        .producer_executables
        .insert(other.id.clone(), b"exe".to_vec());
    captured.artifacts.insert(
        (other.id.clone(), native_ids::digest(b"", b"artifact")),
        b"artifact".to_vec(),
    );
    captured.requested_producers.push(other);
    let leader = store.publication_for_tests().unwrap();
    let first = store
        .publish_native_semantic(
            &graph,
            &capture,
            &native,
            &semantic,
            &captured,
            &leader,
            store.index_baseline().unwrap(),
            &cancel,
        )
        .unwrap();
    fs::write(
        root.path().join("hello.rs"),
        "fn hello() { hello(); hello(); }\n",
    )
    .unwrap();
    let capture = trellis::capture::Capture::admit(&options, &cancel, &|_| {}).unwrap();
    let second = store.publish_stream_semantic_for_tests(
        &options,
        &capture,
        &s::SemanticPublication {
            producers: vec![],
            coverage: vec![],
            provenance: vec![],
            symbols: vec![],
            declaration_bindings: vec![],
            references: vec![],
            call_bindings: vec![],
            type_relationships: vec![],
        },
        &captured,
        &leader,
        &cancel,
        false,
    );
    // A typed empty input cannot impersonate a complete producer manifest.
    assert!(second.is_err());
    assert_eq!(store.status().unwrap().revision, first);
    let capture = trellis::capture::Capture::admit(&options, &cancel, &|_| {}).unwrap();
    let native_only = store
        .publish_stream_native_only_for_tests(&options, &capture, &leader, &cancel)
        .unwrap();
    // Native-first: the changed document of a producer without retained input needs re-import.
    assert!(store.semantic_at(native_only).is_err());
    let current = store
        .semantic_projection_at(native_only, &semantic.producers[0].id, "rust", "hello.rs")
        .unwrap()
        .unwrap();
    assert_eq!(
        current.semantic_status,
        trellis::model::SemanticStatus::NeedsReimport
    );
    assert_eq!(current.semantic_basis_pin, first);
    let status = store.status().unwrap();
    assert!(matches!(
        status.semantic_languages[0].reimport,
        Some(trellis::model::SemanticReimport::NeedsReimport { ref reason }) if !reason.is_empty()
    ));
    assert_ne!(current.basis_native_revision_id, "");
    assert_eq!(
        store.semantic_at(first).unwrap().references,
        semantic.references
    );
}

#[test]
fn descriptor_languages_cover_new_documents_without_prior_language_tuples() {
    let (_state, root, store, cancel, options) = setup();
    let (graph, native, capture) =
        index_workspace_bundle(&options, store.root_id(), &cancel, |_| {}).unwrap();
    let (mut semantic, mut captured) = evidence(&native, root.path());
    semantic.producers[0].languages.push(s::Language::Python);
    captured.requested_producers = semantic.producers.clone();
    let leader = store.publication_for_tests().unwrap();
    let first = store
        .publish_native_semantic(
            &graph,
            &capture,
            &native,
            &semantic,
            &captured,
            &leader,
            store.index_baseline().unwrap(),
            &cancel,
        )
        .unwrap();
    fs::write(root.path().join("added.py"), "def added():\n    pass\n").unwrap();
    let (graph, next, capture) =
        index_workspace_bundle(&options, store.root_id(), &cancel, |_| {}).unwrap();
    let second = store
        .publish_native(&graph, &capture, &next, &leader, first, &cancel)
        .unwrap();
    // A new document in a descriptor language is changed: with no retained input it needs
    // re-import rather than an invented tuple (#620 A6).
    let python = store
        .semantic_projection_at(second, &semantic.producers[0].id, "python", "added.py")
        .unwrap()
        .unwrap();
    assert_eq!(
        python.semantic_status,
        trellis::model::SemanticStatus::NeedsReimport
    );
    assert_eq!(python.semantic_basis_pin, first);
    assert_eq!(
        store.semantic_at(first).unwrap().coverage,
        semantic.coverage
    );
}

#[test]
fn explicit_producer_without_applicable_documents_survives_pins_and_supplied_refresh() {
    let (state, root, store, cancel, options) = setup();
    store.set_retention_clock_for_tests(1_000, 0);
    let (graph, native, capture) =
        index_workspace_bundle(&options, store.root_id(), &cancel, |_| {}).unwrap();
    let (mut semantic, mut captured) = evidence(&native, root.path());
    semantic.producers[0].languages = vec![s::Language::Python];
    captured.requested_producers = semantic.producers.clone();
    semantic.coverage.clear();
    semantic.provenance.clear();
    semantic.symbols.clear();
    semantic.declaration_bindings.clear();
    semantic.references.clear();
    semantic.call_bindings.clear();
    semantic.type_relationships.clear();
    s::validate_evidence(&semantic, &native, &captured).unwrap();
    let leader = store.publication_for_tests().unwrap();
    let first = store
        .publish_native_semantic(
            &graph,
            &capture,
            &native,
            &semantic,
            &captured,
            &leader,
            store.index_baseline().unwrap(),
            &cancel,
        )
        .unwrap();
    assert_eq!(
        store.semantic_at(first).unwrap().producers,
        semantic.producers
    );
    store.set_retention_clock_for_tests(1_001, 1);
    let second = store
        .publish_native(&graph, &capture, &native, &leader, first, &cancel)
        .unwrap();
    assert_eq!(
        store.semantic_at(second).unwrap().producers,
        semantic.producers
    );
    store.set_retention_clock_for_tests(1_901, 901);
    store.release_revision(first, &leader).unwrap();
    store.collect_unreferenced(&leader).unwrap();
    assert!(store.semantic_at(first).is_err());
    drop(leader);
    drop(store);
    let store = Store::open_for_tests(state.path(), root.path()).unwrap();
    let current = store.semantic_at(second).unwrap();
    assert_eq!(current.producers, semantic.producers);
    assert!(current.coverage.is_empty());
    let identity =
        trellis::store::topology::WorkspaceIdentity::discover(Some(root.path()), root.path())
            .unwrap();
    let db = rusqlite::Connection::open(
        state
            .path()
            .join("cache/indexes")
            .join(identity.root_key)
            .join("index.db"),
    )
    .unwrap();
    let violations = db
        .prepare("PRAGMA foreign_key_check")
        .unwrap()
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert!(violations.is_empty(), "{violations:?}");
    let first_key = format!("pin:v1:{}:{}", first.index_generation, first.index_revision);
    for table in [
        "semantic_revision_producers",
        "semantic_requested_producers",
        "semantic_requested_producer_languages",
    ] {
        let rows: i64 = db
            .query_row(
                &format!("SELECT COUNT(*) FROM {table} WHERE revision_id=?1"),
                [&first_key],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(rows, 0, "{table}");
    }
    drop(db);
    let leader = store.publication_for_tests().unwrap();
    fs::write(root.path().join("added.py"), "def added():\n    pass\n").unwrap();
    let (graph, next, capture) =
        index_workspace_bundle(&options, store.root_id(), &cancel, |_| {}).unwrap();
    let (mut refreshed, mut components) = evidence(&next, root.path());
    refreshed.producers[0].id = "semantic.rust".into();
    refreshed.coverage[0].producer_id = "semantic.rust".into();
    for proof in &mut refreshed.provenance {
        proof.producer_id = "semantic.rust".into();
        proof.basis.as_mut().unwrap().producer_id = "semantic.rust".into();
    }
    components.producer_executables = BTreeMap::from([("semantic.rust".into(), b"exe".to_vec())]);
    components.artifacts = BTreeMap::from([(
        ("semantic.rust".into(), native_ids::digest(b"", b"artifact")),
        b"artifact".to_vec(),
    )]);
    components.requested_producers = refreshed.producers.clone();
    let third = store
        .publish_native_semantic(
            &graph,
            &capture,
            &next,
            &refreshed,
            &components,
            &leader,
            second,
            &cancel,
        )
        .unwrap();
    let snapshot = store.semantic_at(third).unwrap();
    assert!(snapshot.producers.contains(&semantic.producers[0]));
    assert!(snapshot.coverage.iter().any(|row| {
        row.producer_id == semantic.producers[0].id
            && row.language == s::Language::Python
            && row.document_path == "added.py"
            && row.state == s::CoverageState::NotRequested
    }));
    assert_eq!(
        store.semantic_at(second).unwrap().producers,
        semantic.producers
    );
}

#[test]
fn semantic_executable_drift_child() {
    let Ok(state) = std::env::var("TRELLIS_SEMANTIC_DRIFT_STATE") else {
        return;
    };
    let workspace =
        std::path::PathBuf::from(std::env::var("TRELLIS_SEMANTIC_DRIFT_WORKSPACE").unwrap());
    let store = Store::open_for_tests(std::path::Path::new(&state), &workspace).unwrap();
    let previous = store.index_baseline().unwrap();
    let modes = std::sync::Mutex::new(Vec::new());
    trellis::index_coordinator::IndexJobCoordinator::prepare(&store, None)
        .unwrap()
        .run_serving(
            &IndexOptions::new(workspace),
            &Arc::new(AtomicBool::new(false)),
            |progress| {
                if progress.phase.starts_with("mode:") {
                    modes.lock().unwrap().push(progress.phase);
                }
            },
        )
        .unwrap();
    assert_eq!(modes.into_inner().unwrap(), vec!["mode:unchanged"]);
    let fresh = store.status().unwrap().revision;
    assert_eq!(fresh.index_generation, previous.index_generation);
    assert_eq!(fresh.index_revision, previous.index_revision + 1);
}

#[test]
fn rebuilt_executable_retains_semantic_head_context_without_reusing_evidence() {
    use sha2::{Digest, Sha256};
    use std::io::Write;

    let (state, root, store, cancel, options) = setup();
    // A module whose other candidate Git ignores (#2154): absent now, there at the rebuild.
    let text = "fn hello() { hello(); }\nmod hello;\n";
    fs::write(root.path().join("hello.rs"), text).unwrap();
    fs::write(root.path().join(".gitignore"), "hello/\n").unwrap();
    fs::create_dir(root.path().join("hello")).unwrap();
    let (graph, native, capture) =
        index_workspace_bundle(&options, store.root_id(), &cancel, |_| {}).unwrap();
    let (semantic, captured) = evidence(&native, root.path());
    let leader = store.publication_for_tests().unwrap();
    let first = store
        .publish_native_semantic(
            &graph,
            &capture,
            &native,
            &semantic,
            &captured,
            &leader,
            store.index_baseline().unwrap(),
            &cancel,
        )
        .unwrap();
    let prior = store.semantic_at(first).unwrap();
    assert_eq!(prior.coverage[0].state, s::CoverageState::Complete);
    drop(leader);
    drop(store);
    fs::write(root.path().join("hello/mod.rs"), "").unwrap();

    // A fresh process must observe a genuinely different running executable,
    // while its extractor hash and every repository input remain unchanged.
    let binary = state.path().join("semantic-rebuilt-executable");
    fs::copy(std::env::current_exe().unwrap(), &binary).unwrap();
    let mut image = fs::OpenOptions::new().append(true).open(&binary).unwrap();
    image
        .write_all(b"TRELLIS-SEMANTIC-METADATA-ONLY-REBUILD")
        .unwrap();
    image.sync_all().unwrap();
    drop(image);
    let rebuilt_hash = hex::encode(Sha256::digest(fs::read(&binary).unwrap()));
    assert_ne!(rebuilt_hash, native.producer.executable_hash);
    let output = std::process::Command::new(&binary)
        .arg("--exact")
        .arg(child_test_name("semantic_executable_drift_child"))
        .arg("--nocapture")
        .env("TRELLIS_SEMANTIC_DRIFT_STATE", state.path())
        .env("TRELLIS_SEMANTIC_DRIFT_WORKSPACE", root.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "rebuilt semantic publication failed: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let store = Store::open_for_tests(state.path(), root.path()).unwrap();
    let second = store.status().unwrap().revision;
    assert_eq!(second.index_generation, first.index_generation);
    assert_eq!(second.index_revision, first.index_revision + 1);
    let status = store.status().unwrap();
    let language = status
        .semantic_languages
        .iter()
        .find(|row| row.language == "rust")
        .unwrap();
    assert!(
        matches!(language.reimport, Some(trellis::model::SemanticReimport::NeedsReimport { ref reason }) if !reason.is_empty()),
        "executable drift must explain the lost external evidence: {language:?}"
    );
    assert!(
        language
            .semantic_note
            .as_ref()
            .is_some_and(|note| !note.is_empty())
    );
    assert_eq!(status.semantic_note, language.semantic_note);
    assert_eq!(
        language.semantic_state,
        trellis::model::SemanticState::Unavailable
    );
    let current = store.semantic_at(second).unwrap();
    assert_eq!(current.producers, prior.producers);
    assert_eq!(current.coverage.len(), prior.coverage.len());
    let coverage = &current.coverage[0];
    assert_eq!(coverage.state, s::CoverageState::Omitted);
    assert!(coverage.requested);
    assert!(!coverage.selected);
    assert_eq!(coverage.producer_id, prior.coverage[0].producer_id);
    assert_eq!(coverage.language, prior.coverage[0].language);
    assert_eq!(coverage.source_set_id, prior.coverage[0].source_set_id);
    assert_eq!(coverage.document_path, prior.coverage[0].document_path);
    assert_eq!(coverage.supported_roles, prior.coverage[0].supported_roles);
    assert!(coverage.observed_roles.is_empty());
    assert_ne!(coverage.revision_id, native.revision.id);
    assert!(current.provenance.is_empty());
    assert!(current.symbols.is_empty());
    assert!(current.declaration_bindings.is_empty());
    assert!(current.references.is_empty());
    assert!(current.call_bindings.is_empty());
    assert!(current.type_relationships.is_empty());
    assert_eq!(store.semantic_at(first).unwrap(), prior);
    drop(store);

    let identity =
        trellis::store::topology::WorkspaceIdentity::discover(Some(root.path()), root.path())
            .unwrap();
    let db = rusqlite::Connection::open(
        state
            .path()
            .join("cache/indexes")
            .join(identity.root_key)
            .join("index.db"),
    )
    .unwrap();
    let first_key = format!("pin:v1:{}:{}", first.index_generation, first.index_revision);
    let second_key = format!(
        "pin:v1:{}:{}",
        second.index_generation, second.index_revision
    );
    let rows = |table: &str, columns: &str, key: &str| {
        db.prepare(&format!(
            "SELECT json_array({columns}) FROM {table} WHERE revision_id=?1 ORDER BY 1"
        ))
        .unwrap()
        .query_map([key], |row| row.get::<_, String>(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
    };
    for (table, columns) in [
        ("semantic_revision_producers", "id,version"),
        ("semantic_requested_producers", "id,version,executable_hash"),
        (
            "semantic_requested_producer_languages",
            "id,language,ordinal",
        ),
        ("revision_documents", "language,path,vid,gid,cid"),
    ] {
        let previous = rows(table, columns, &first_key);
        assert!(!previous.is_empty(), "{table}");
        assert_eq!(rows(table, columns, &second_key), previous, "{table}");
    }
    // The facts are kept, but the rebuild looked for the module's files itself.
    for (key, unclear) in [(&first_key, None), (&second_key, text.find("mod"))] {
        let found = rows("revision_documents", "path,unclear_module", key);
        assert_eq!(found, [json!(["hello.rs", unclear]).to_string()]);
    }
    let (revision_id, toolchain_hash): (String, String) = db
        .query_row(
            "SELECT native_revision_id,toolchain_hash FROM native_revisions WHERE id=?1",
            [&second_key],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(revision_id, coverage.revision_id);
    assert_ne!(toolchain_hash, native.revision.toolchain_hash);
    let bound_hash: String = db
        .query_row(
            "SELECT producer_sha FROM revision_producer_bindings WHERE revision_id=?1",
            [&second_key],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(bound_hash, rebuilt_hash);
    let violations = db
        .prepare("PRAGMA foreign_key_check")
        .unwrap()
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert!(violations.is_empty(), "{violations:?}");
}

/// A child test's libtest name in the grouped test binary, which names this
/// module's tests `<module>::<test>`.
fn child_test_name(test: &str) -> String {
    format!("{}::{test}", module_path!().split_once("::").unwrap().1)
}
