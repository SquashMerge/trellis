use super::batch::{self, scan_artifact};
use super::profiles::{self, Target};
use super::{ProducerName, TrustProfile};
use crate::semantic_batch::descriptor::{
    Generation, GenerationComponent, GenerationOrigin, GenerationTrust,
};
use crate::semantic_batch::limits::BatchLimits;
use protobuf::Message;

const ID: &str = "0123456789abcdef0123456789abcdef";

fn artifact(project_root: &str, paths: &[&str]) -> Vec<u8> {
    let mut index = scip::types::Index::new();
    let mut metadata = scip::types::Metadata::new();
    metadata.project_root = project_root.into();
    index.metadata = Some(metadata).into();
    for path in paths {
        let mut document = scip::types::Document::new();
        document.relative_path = (*path).into();
        index.documents.push(document);
    }
    index.write_to_bytes().unwrap()
}

/// The owner-configured artifact copy enforces the same cap at its exact boundary. The source
/// is sparse, but each case writes and hashes a full cap's worth of copy.
#[test]
fn copy_artifact_keeps_the_production_cap_at_its_boundary() {
    let cap = BatchLimits::PRODUCTION.artifact_bytes;
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("index.scip");
    std::fs::File::create(&source)
        .unwrap()
        .set_len(cap + 1)
        .unwrap();
    let over = temp.path().join("over");
    std::fs::create_dir(&over).unwrap();
    assert_eq!(
        batch::copy_artifact(&source, &over)
            .unwrap_err()
            .to_string(),
        "limit_exceeded: artifact bytes"
    );
    std::fs::File::options()
        .write(true)
        .open(&source)
        .unwrap()
        .set_len(cap)
        .unwrap();
    let within = temp.path().join("within");
    std::fs::create_dir(&within).unwrap();
    assert_eq!(batch::copy_artifact(&source, &within).unwrap().1, cap);
}

#[test]
fn artifact_scan_reads_project_root_and_documents() {
    let scan = scan_artifact(&artifact("file:///w", &["src/a.js", "src/b.js"])).unwrap();
    assert_eq!(scan.project_root, "file:///w");
    assert_eq!(
        scan.documents.into_iter().collect::<Vec<_>>(),
        ["src/a.js", "src/b.js"]
    );
    assert_eq!(
        scan_artifact(&artifact("", &[])).unwrap(),
        Default::default()
    );
}

/// Concatenated `Index` messages, as scip-typescript writes one per document, each document
/// tagged with a `language` so a test can tell which copy was kept.
fn stream(documents: &[(&str, &str)]) -> Vec<u8> {
    let mut bytes = artifact("", &[]);
    for (path, tag) in documents {
        let mut index = scip::types::Index::new();
        let mut document = scip::types::Document::new();
        document.relative_path = (*path).into();
        document.language = (*tag).into();
        index.documents.push(document);
        bytes.extend(index.write_to_bytes().unwrap());
    }
    bytes
}

/// #1511: scip-typescript 0.4.0 emits a file once per project that includes it; the first
/// document emitted is kept, every other field stays byte for byte.
#[test]
fn first_documents_keeps_the_first_emitted_copy_of_each_path() {
    let repeated = stream(&[
        ("src/a.ts", "app"),
        ("src/typings.d.ts", "app"),
        ("src/a.spec.ts", "spec"),
        ("src/typings.d.ts", "spec"),
        ("src/a.ts", "spec"),
    ]);
    let kept = batch::first_documents(&repeated).unwrap().unwrap();
    assert_eq!(
        kept,
        stream(&[
            ("src/a.ts", "app"),
            ("src/typings.d.ts", "app"),
            ("src/a.spec.ts", "spec"),
        ])
    );
    let index = scip::types::Index::parse_from_bytes(&kept).unwrap();
    assert!(index.metadata.is_some());
    assert_eq!(index.documents.len(), 3);
    assert_eq!(index.documents[1].language, "app");
    // Nothing repeats: nothing to rewrite.
    assert_eq!(
        batch::first_documents(&stream(&[("a.ts", "x"), ("b.ts", "x")])).unwrap(),
        None
    );
    assert!(batch::first_documents(&[0x12, 0x05, 0x0a]).is_err());
}

#[test]
fn artifact_scan_is_bounded() {
    let code = |bytes: &[u8]| scan_artifact(bytes).unwrap_err().to_string();
    let full = artifact("file:///w", &["src/a.js"]);
    for cut in [1, full.len() - 1] {
        assert!(
            code(&full[..cut]).starts_with("producer_output_invalid"),
            "truncation at {cut}"
        );
    }
    let long = "p".repeat(4097);
    assert!(code(&artifact("", &[&long])).starts_with("producer_output_invalid: document path"));
    let many: Vec<String> = (0..100_001).map(|n| format!("d{n}")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    assert!(code(&artifact("", &many)).starts_with("producer_output_invalid: artifact documents"));
    let oversized = vec![0_u8; BatchLimits::PRODUCTION.artifact_bytes as usize + 1];
    assert_eq!(code(&oversized), "limit_exceeded: producer artifact bytes");
    // A document without a path and a non-UTF-8 root are not artifacts Trellis can describe.
    let mut document = scip::types::Document::new();
    document.language = "javascript".into();
    let mut index = scip::types::Index::new();
    index.documents.push(document);
    assert!(code(&index.write_to_bytes().unwrap()).starts_with("producer_output_invalid"));
    assert!(code(&[0x0a, 0x03, 0x1a, 0x01, 0xff]).starts_with("producer_output_invalid"));
}

fn resolution() -> super::detect::Resolution {
    use super::detect::{Exe, Resolution, Verification};
    let exe = |path: &str| Exe {
        path: path.into(),
        sha256: "ab".repeat(32),
        dir: "/bin".into(),
    };
    Resolution {
        launcher: "/opt/launcher".into(),
        verification: Verification {
            method: "testStub",
            observed: String::new(),
        },
        node: Some(exe("/nodes/node")),
        java: Some(exe("/jdk/bin/java")),
        java_home: None,
        build_tool: None,
        rustup: Some(exe("/opt/rustup")),
        python3: Some(exe("/py/python3")),
        site_packages: None,
    }
}

fn generation(table_for: Option<(Target, TrustProfile)>) -> Generation {
    let (origin, table) = match table_for {
        Some((target, trust)) => (
            GenerationOrigin::TrellisRun,
            profiles::run_generation(&profiles::row(target, trust).unwrap(), &resolution()),
        ),
        None => (GenerationOrigin::OwnerPickup, profiles::pickup_generation()),
    };
    batch::run_generation(&table, origin, ID)
}

#[test]
fn generation_table_per_origin_and_producer() {
    use GenerationComponent::{
        Config, DependencyManifests, ExternalInputs, ProducerExecutable, ProducerVersion, Runtime,
        Source,
    };
    for producer in [ProducerName::ScipTypescript] {
        for trust in [TrustProfile::Restricted, TrustProfile::Trusted] {
            let g = generation(Some((Target::Real(producer), trust)));
            assert_eq!(
                g.observed,
                [
                    Source,
                    Config,
                    DependencyManifests,
                    ProducerVersion,
                    Runtime
                ]
            );
            assert_eq!(g.asserted, [ProducerExecutable, ExternalInputs]);
            assert_eq!(g.runtime.len(), 1);
            assert_eq!(g.runtime[0].name, "node");
        }
    }
    // Pyrefly is one native executable, verified by hash like scip-java's launcher (#1506).
    for producer in [
        ProducerName::ScipJava,
        ProducerName::Pyrefly,
        ProducerName::RustAnalyzer,
    ] {
        let g = generation(Some((Target::Real(producer), TrustProfile::Trusted)));
        assert_eq!(
            g.observed,
            [
                Source,
                Config,
                DependencyManifests,
                ProducerVersion,
                ProducerExecutable
            ]
        );
        assert_eq!(g.asserted, [Runtime, ExternalInputs]);
        assert!(g.runtime.is_empty());
    }
    let stub = generation(Some((Target::Stub, TrustProfile::Restricted)));
    assert_eq!(stub.observed, [Source, Config, DependencyManifests]);
    assert!(stub.runtime.is_empty());
    assert_eq!(stub.trust_profile, Some(GenerationTrust::Restricted));
    let pickup = generation(None);
    assert!(pickup.observed.is_empty());
    assert_eq!(pickup.asserted, GenerationComponent::ALL);
    assert_eq!(pickup.trust_profile, None);
    assert_eq!(pickup.origin, GenerationOrigin::OwnerPickup);
}

#[cfg(feature = "test-support")]
mod with_store {
    use super::{ID, artifact, batch};
    use crate::{
        indexer::{IndexOptions, index_workspace_bundle},
        producer::batch::BatchSpec,
        semantic_batch::{
            BatchLimits,
            descriptor::{Descriptor, PageKind, SourceManifestHasher},
        },
        store::Store,
    };
    use std::{
        fs,
        path::{Path, PathBuf},
        sync::{Arc, atomic::AtomicBool},
    };

    struct World {
        _state: tempfile::TempDir,
        _workspace: tempfile::TempDir,
        root: PathBuf,
        store: Store,
    }

    fn world(files: &[(String, String)]) -> World {
        let state = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(workspace.path()).unwrap();
        for (path, text) in files {
            let target = root.join(path);
            fs::create_dir_all(target.parent().unwrap()).unwrap();
            fs::write(target, text).unwrap();
        }
        let store = Store::open_for_tests(state.path(), &root).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let (graph, native, capture) = index_workspace_bundle(
            &IndexOptions::new(root.clone()),
            store.root_id(),
            &cancel,
            |_| {},
        )
        .unwrap();
        let leader = store.publication_for_tests().unwrap();
        store
            .publish_native(
                &graph,
                &capture,
                &native,
                &leader,
                store.index_baseline().unwrap(),
                &cancel,
            )
            .unwrap();
        drop(leader);
        World {
            _state: state,
            _workspace: workspace,
            root,
            store,
        }
    }

    fn js(names: &[&str]) -> Vec<(String, String)> {
        names
            .iter()
            .map(|name| (format!("src/{name}.js"), format!("function {name}(){{}}\n")))
            .collect()
    }

    /// Writes `bytes` as the pickup artifact and the batch for it; returns the batch directory.
    fn write(world: &World, bytes: &[u8]) -> anyhow::Result<(PathBuf, Descriptor)> {
        let dir = world._state.path().join(format!("pickups-{ID}"));
        fs::create_dir_all(dir.join("out")).unwrap();
        fs::write(dir.join(batch::ARTIFACT_PATH), bytes).unwrap();
        let (pin, languages) = batch::pickup_target("scip-typescript").unwrap();
        let head = world.store.index_baseline().unwrap();
        let written = world.store.with_native_reader(head, |reader| {
            batch::write_batch(
                reader,
                &BatchSpec {
                    pin: &pin,
                    languages,
                    workspace: &world.root,
                    dir: &dir,
                    generation: batch::pickup_generation(ID),
                    snapshot: false,
                    delta: None,
                    nested: None,
                    expansions: None,
                },
            )
        })?;
        let descriptor = Descriptor::parse(&fs::read(&written.descriptor).unwrap()).unwrap();
        Ok((dir, descriptor))
    }

    /// Writes the batch for `bytes` with a run's handoff: the root's validated `sidecar` and
    /// what the run's expansion budget has left (#1690).
    fn write_with_handoff(
        world: &World,
        bytes: &[u8],
        sidecar: &crate::expansions::ValidatedSidecar,
        budget: crate::expansions::Budget,
    ) -> anyhow::Result<(PathBuf, Descriptor)> {
        let dir = world._state.path().join(format!("run-{ID}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("out")).unwrap();
        fs::write(dir.join(batch::ARTIFACT_PATH), bytes).unwrap();
        let (pin, languages) = batch::pickup_target("scip-typescript").unwrap();
        let head = world.store.index_baseline().unwrap();
        let written = world.store.with_native_reader(head, |reader| {
            batch::write_batch(
                reader,
                &BatchSpec {
                    pin: &pin,
                    languages,
                    workspace: &world.root,
                    dir: &dir,
                    generation: batch::pickup_generation(ID),
                    snapshot: false,
                    delta: None,
                    nested: None,
                    expansions: Some(batch::Expansions {
                        root: Some(sidecar),
                        budget,
                    }),
                },
            )
        })?;
        let descriptor = Descriptor::parse(&fs::read(&written.descriptor).unwrap()).unwrap();
        Ok((dir, descriptor))
    }

    /// The writer composes the batch's sidecar within what the run's expansion budget has left
    /// (#1690 B2): its decode of the root's entries and its output are reserved first, so a
    /// budget that cannot hold them fails the batch, typed, before anything is written.
    #[test]
    fn the_writer_reserves_its_decode_and_output_from_the_run_budget() {
        let world = world(&js(&["a", "b"]));
        let artifact = artifact("", &["src/a.js", "src/b.js"]);
        let entry = |path: &str| {
            let text = fs::read(world.root.join(path)).unwrap();
            serde_json::json!({"path": path, "sha256": crate::scip_raw::sha(&text),
                "status": "complete", "triggers": [], "uses": [], "generated": [], "members": []})
        };
        let sidecar = serde_json::to_vec(
            &serde_json::json!({"v": 1, "documents": [entry("src/a.js"), entry("src/b.js")]}),
        )
        .unwrap();
        let charge = crate::expansions::charge_of(&sidecar);
        let validated = crate::expansions::ValidatedSidecar::assume_validated(sidecar);
        let budget = |memory: u64| crate::expansions::Budget {
            bytes: 1 << 20,
            rows: 1000,
            memory,
        };
        // The root's decode alone does not fit.
        let error = write_with_handoff(&world, &artifact, &validated, budget(charge.memory - 1))
            .unwrap_err();
        assert!(
            format!("{error:#}").contains("limit_exceeded: extension memory"),
            "{error:#}"
        );
        // The decode fits, the output does not.
        let error = write_with_handoff(&world, &artifact, &validated, budget(charge.memory + 10))
            .unwrap_err();
        assert!(
            format!("{error:#}").contains("limit_exceeded: extension memory"),
            "{error:#}"
        );
        // With room for both, the sidecar names the root's entries `resident`.
        let (dir, descriptor) =
            write_with_handoff(&world, &artifact, &validated, budget(1 << 20)).unwrap();
        let extension = &descriptor.extensions.as_ref().unwrap()[0];
        let written: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.join(&extension.relative_path)).unwrap()).unwrap();
        let sources: Vec<&str> = written["documents"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["source"].as_str().unwrap())
            .collect();
        assert_eq!(sources, ["resident", "resident"]);
    }

    /// The omission retry (#1636) drops the nested roots' entries; the run returns the live
    /// memory they held before writing again (#1690 B2), while their bytes and records stay
    /// charged, so a root-only sidecar that fits by itself is written even when it did not fit
    /// beside them.
    #[test]
    fn the_omission_retry_writes_a_root_only_sidecar_with_the_dropped_entries_given_back() {
        let world = world(&js(&["a", "b"]));
        let artifact = artifact("", &["src/a.js", "src/b.js"]);
        let entry = |path: &str| {
            let text = fs::read(world.root.join(path)).unwrap();
            serde_json::json!({"path": path, "sha256": crate::scip_raw::sha(&text),
                "status": "complete", "triggers": [], "uses": [], "generated": [], "members": []})
        };
        let sidecar = serde_json::to_vec(
            &serde_json::json!({"v": 1, "documents": [entry("src/a.js"), entry("src/b.js")]}),
        )
        .unwrap();
        let root = crate::expansions::charge_of(&sidecar);
        let validated = crate::expansions::ValidatedSidecar::assume_validated(sidecar);
        // What the run had left once the nested roots' kept entries took their charge: enough
        // for the root-only sidecar (its decode and its output) only with that charge back.
        let nested_charge = crate::expansions::Budget {
            bytes: 200,
            rows: 4,
            memory: 4_000,
        };
        let mut left = crate::expansions::Budget {
            bytes: 1 << 20,
            rows: 1000,
            memory: root.memory + root.bytes + 2 * nested_charge.memory,
        };
        left.memory -= nested_charge.memory + nested_charge.memory;
        let stale = write_with_handoff(&world, &artifact, &validated, left).unwrap_err();
        assert!(
            format!("{stale:#}").contains("limit_exceeded: extension memory"),
            "{stale:#}"
        );
        let before = left;
        left.release(nested_charge);
        left.release(nested_charge);
        assert_eq!((left.bytes, left.rows), (before.bytes, before.rows));
        assert_eq!(left.memory, before.memory + 2 * nested_charge.memory);
        let (_, descriptor) = write_with_handoff(&world, &artifact, &validated, left).unwrap();
        assert!(descriptor.extensions.is_some());
    }

    fn rows(
        dir: &Path,
        entry: &crate::semantic_batch::descriptor::PageEntry,
    ) -> Vec<serde_json::Value> {
        let page: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.join(&entry.relative_path)).unwrap()).unwrap();
        page["rows"].as_array().unwrap().clone()
    }

    #[test]
    fn descriptor_header_matches_retained_revision() {
        let world = world(&js(&["a", "b"]));
        let (dir, descriptor) = write(&world, &artifact("", &["src/a.js", "src/b.js"])).unwrap();
        let head = world.store.index_baseline().unwrap();
        let header = world
            .store
            .with_native_reader(head, |reader| reader.header())
            .unwrap();
        assert_eq!(descriptor.source_revision, header.revision.id);
        assert_eq!(descriptor.source_set.id, header.source_set.id);
        assert_eq!(descriptor.source_set.root_id, header.source_set.root_id);
        assert_eq!(
            descriptor.components.config_hash,
            header.revision.config_hash
        );
        assert_eq!(
            descriptor.metadata.project_root,
            crate::scip_admission::file_uri(&world.root).unwrap()
        );
        assert_eq!(descriptor.generation, Some(batch::pickup_generation(ID)));
        let expected = world
            .store
            .with_native_reader(head, |reader| {
                let mut hasher = SourceManifestHasher::new(&header.source_set.id);
                let mut inventory = reader.inventory()?;
                while let Some(document) = inventory.next_document()? {
                    hasher.push(
                        &document.key.language,
                        &document.key.path,
                        &document.content_hash,
                    );
                }
                Ok(hasher.finish())
            })
            .unwrap();
        assert_eq!(descriptor.source_manifest_hash, expected);
        let limits = BatchLimits::PRODUCTION;
        descriptor.check_pages(&limits).unwrap();
        descriptor.check_artifacts(&limits).unwrap();
        descriptor.check_paths(&dir).unwrap();
        let bytes = fs::read(dir.join(batch::ARTIFACT_PATH)).unwrap();
        assert_eq!(descriptor.artifacts[0].sha256, crate::scip_raw::sha(&bytes));
        assert_eq!(descriptor.artifacts[0].byte_length, bytes.len() as u64);
        assert_eq!(descriptor.completion, crate::scip_raw::Completion::Complete);
    }

    #[test]
    fn pages_partition_inventory_within_limits() {
        let names: Vec<String> = (0..1050).map(|n| format!("f{n:04}")).collect();
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let world = world(&js(&refs));
        let paths: Vec<String> = names.iter().map(|n| format!("src/{n}.js")).collect();
        let path_refs: Vec<&str> = paths.iter().map(String::as_str).collect();
        let (dir, descriptor) = write(&world, &artifact("", &path_refs)).unwrap();
        let limits = BatchLimits::PRODUCTION;
        descriptor.check_pages(&limits).unwrap();
        for kind in [PageKind::Source, PageKind::Coverage] {
            let pages: Vec<_> = descriptor.pages.iter().filter(|p| p.kind == kind).collect();
            assert_eq!(
                pages.iter().map(|p| p.row_count).collect::<Vec<_>>(),
                [1000, 50],
                "{kind:?}"
            );
            for page in &pages {
                assert!(page.byte_length <= limits.page_bytes);
                assert!(page.relative_path.starts_with("batch/"));
            }
            let all: Vec<String> = pages
                .iter()
                .flat_map(|page| rows(&dir, page))
                .map(|row| row["relativePath"].as_str().unwrap().to_owned())
                .collect();
            assert_eq!(all, paths, "{kind:?} rows partition the inventory in order");
        }
        assert_eq!(descriptor.totals.source_documents, 1050);
        assert_eq!(descriptor.totals.covered_documents, 1050);
    }

    #[test]
    fn missing_documents_marked_failed() {
        let world = world(&js(&["a", "b", "c"]));
        let (dir, descriptor) = write(&world, &artifact("", &["src/b.js"])).unwrap();
        assert_eq!(descriptor.completion, crate::scip_raw::Completion::Partial);
        assert_eq!(descriptor.totals.covered_documents, 1);
        assert_eq!(descriptor.totals.excluded_documents, 2);
        let coverage = descriptor
            .pages
            .iter()
            .find(|page| page.kind == PageKind::Coverage)
            .unwrap();
        let by_path: Vec<(String, serde_json::Value, serde_json::Value)> = rows(&dir, coverage)
            .into_iter()
            .map(|row| {
                (
                    row["relativePath"].as_str().unwrap().to_owned(),
                    row["artifact"].clone(),
                    row["exclusion"].clone(),
                )
            })
            .collect();
        assert_eq!(
            by_path,
            [
                ("src/a.js".into(), serde_json::Value::Null, "failed".into()),
                ("src/b.js".into(), 0.into(), serde_json::Value::Null),
                ("src/c.js".into(), serde_json::Value::Null, "failed".into()),
            ]
        );
    }

    #[test]
    fn writer_refuses_unadmitted_project_root_and_missing_artifact() {
        let world = world(&js(&["a"]));
        let error = write(&world, &artifact("file:///elsewhere", &["src/a.js"])).unwrap_err();
        assert_eq!(error.to_string(), "producer_output_invalid: project root");
        for spelling in [
            crate::scip_admission::file_uri(&world.root).unwrap(),
            format!("{}/", crate::scip_admission::file_uri(&world.root).unwrap()),
        ] {
            let (_, descriptor) = write_again(&world, &artifact(&spelling, &["src/a.js"]));
            assert_eq!(descriptor.metadata.project_root, spelling);
        }
        let dir = world._state.path().join("empty");
        fs::create_dir_all(&dir).unwrap();
        let (pin, languages) = batch::pickup_target("scip-typescript").unwrap();
        let head = world.store.index_baseline().unwrap();
        let error = world
            .store
            .with_native_reader(head, |reader| {
                batch::write_batch(
                    reader,
                    &BatchSpec {
                        pin: &pin,
                        languages,
                        workspace: &world.root,
                        dir: &dir,
                        generation: batch::pickup_generation(ID),
                        snapshot: false,
                        delta: None,
                        nested: None,
                        expansions: None,
                    },
                )
            })
            .unwrap_err();
        assert!(error.to_string().starts_with("producer_output_missing"));
    }

    fn mixed() -> Vec<(String, String)> {
        [
            ("src/a.js", "function a() {}\n"),
            ("src/b.ts", "function b(): void {}\n"),
            ("src/c.tsx", "function c(): void {}\n"),
            ("tools/d.py", "def d():\n    pass\n"),
        ]
        .into_iter()
        .map(|(path, text)| (path.to_owned(), text.to_owned()))
        .collect()
    }

    fn write_languages(
        world: &World,
        bytes: &[u8],
        languages: &[&str],
    ) -> anyhow::Result<(PathBuf, Descriptor)> {
        let dir = world._state.path().join(format!("pickups-{ID}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("out")).unwrap();
        fs::write(dir.join(batch::ARTIFACT_PATH), bytes).unwrap();
        let (pin, _) = batch::pickup_target("scip-typescript").unwrap();
        let head = world.store.index_baseline().unwrap();
        let written = world.store.with_native_reader(head, |reader| {
            batch::write_batch(
                reader,
                &BatchSpec {
                    pin: &pin,
                    languages,
                    workspace: &world.root,
                    dir: &dir,
                    generation: batch::pickup_generation(ID),
                    snapshot: false,
                    delta: None,
                    nested: None,
                    expansions: None,
                },
            )
        })?;
        let descriptor = Descriptor::parse(&fs::read(&written.descriptor).unwrap()).unwrap();
        Ok((dir, descriptor))
    }

    fn coverage(
        dir: &Path,
        descriptor: &Descriptor,
    ) -> Vec<(String, String, serde_json::Value, serde_json::Value)> {
        let page = descriptor
            .pages
            .iter()
            .find(|page| page.kind == PageKind::Coverage)
            .unwrap();
        rows(dir, page)
            .into_iter()
            .map(|row| {
                (
                    row["language"].as_str().unwrap().to_owned(),
                    row["relativePath"].as_str().unwrap().to_owned(),
                    row["artifact"].clone(),
                    row["exclusion"].clone(),
                )
            })
            .collect()
    }

    #[test]
    fn mixed_inventory_is_one_artifact_covering_both_languages_in_contract_order() {
        let world = world(&mixed());
        let bytes = artifact("", &["src/c.tsx", "src/b.ts", "src/a.js"]);
        let (dir, descriptor) =
            write_languages(&world, &bytes, &["typescript", "javascript"]).unwrap();
        assert_eq!(descriptor.artifacts.len(), 1);
        assert_eq!(
            descriptor.artifacts[0].languages,
            ["javascript", "typescript"]
        );
        assert_eq!(descriptor.completion, crate::scip_raw::Completion::Complete);
        assert_eq!(descriptor.totals.source_documents, 4);
        assert_eq!(descriptor.totals.covered_documents, 3);
        assert_eq!(descriptor.totals.excluded_documents, 0);
        let none = serde_json::Value::Null;
        assert_eq!(
            coverage(&dir, &descriptor),
            [
                (
                    "javascript".into(),
                    "src/a.js".into(),
                    0.into(),
                    none.clone()
                ),
                (
                    "typescript".into(),
                    "src/b.ts".into(),
                    0.into(),
                    none.clone()
                ),
                ("typescript".into(), "src/c.tsx".into(), 0.into(), none),
            ],
            "the python document is outside the pin, so it has a source row and no coverage row"
        );
        let limits = BatchLimits::PRODUCTION;
        descriptor.check_pages(&limits).unwrap();
        descriptor.check_artifacts(&limits).unwrap();
    }

    #[test]
    fn a_typescript_document_the_artifact_omits_is_failed() {
        let world = world(&mixed());
        let (dir, descriptor) = write_languages(
            &world,
            &artifact("", &["src/a.js", "src/b.ts"]),
            &["javascript", "typescript"],
        )
        .unwrap();
        assert_eq!(descriptor.completion, crate::scip_raw::Completion::Partial);
        let rows = coverage(&dir, &descriptor);
        assert_eq!(
            rows[2],
            (
                "typescript".into(),
                "src/c.tsx".into(),
                serde_json::Value::Null,
                "failed".into()
            )
        );
    }

    #[test]
    fn a_language_outside_the_spec_is_not_requested() {
        let world = world(&mixed());
        let (dir, descriptor) =
            write_languages(&world, &artifact("", &["src/a.js"]), &["javascript"]).unwrap();
        assert_eq!(descriptor.artifacts[0].languages, ["javascript"]);
        assert_eq!(descriptor.totals.covered_documents, 1);
        assert_eq!(descriptor.totals.excluded_documents, 2);
        let rows = coverage(&dir, &descriptor);
        assert_eq!(rows[1].3, "notRequested");
        assert_eq!(rows[2].3, "notRequested");
    }

    #[test]
    fn spec_languages_must_be_pinned_and_nonempty() {
        let world = world(&mixed());
        for languages in [&["python"][..], &["javascript", "rust"][..], &[][..]] {
            let error = write_languages(&world, &artifact("", &["src/a.js"]), languages)
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("artifact language"),
                "{languages:?}: {error}"
            );
        }
    }

    /// #1511: a scip-typescript artifact that repeats a document imports its first copy: the
    /// batch freezes the kept bytes into the snapshot and names that.
    #[test]
    fn a_repeated_scip_typescript_document_keeps_its_first_copy() {
        let world = world(&js(&["a", "b"]));
        let repeated = super::stream(&[
            ("src/a.js", "first"),
            ("src/b.js", "first"),
            ("src/a.js", "second"),
        ]);
        let (dir, descriptor) = write(&world, &repeated).unwrap();
        let kept = super::stream(&[("src/a.js", "first"), ("src/b.js", "first")]);
        assert_eq!(descriptor.artifacts[0].relative_path, batch::SNAPSHOT_PATH);
        assert_eq!(fs::read(dir.join(batch::SNAPSHOT_PATH)).unwrap(), kept);
        assert_eq!(descriptor.artifacts[0].sha256, crate::scip_raw::sha(&kept));
        assert_eq!(descriptor.totals.covered_documents, 2);
        assert_eq!(descriptor.completion, crate::scip_raw::Completion::Complete);
        // An artifact with no repeat keeps its own path.
        let (_, descriptor) = write_again(&world, &artifact("", &["src/a.js", "src/b.js"]));
        assert_eq!(descriptor.artifacts[0].relative_path, batch::ARTIFACT_PATH);
    }

    fn write_again(world: &World, bytes: &[u8]) -> (PathBuf, Descriptor) {
        let dir = world._state.path().join(format!("pickups-{ID}"));
        fs::remove_dir_all(&dir).unwrap();
        write(world, bytes).unwrap()
    }

    /// #1510: a scip-java batch drops the artifact's documents under build output directories
    /// that the inventory does not hold (Gradle `build/`, Maven `target/`, and the root build
    /// file's `buildDir`), names a filtered copy, and reports the count. A document the
    /// inventory holds under such a directory, and any other unlisted document, are kept.
    #[test]
    fn scip_java_drops_generated_sources_under_build_output_directories() {
        let files: Vec<(String, String)> = [
            ("build.gradle", "plugins { id 'java' }\nbuildDir = 'out'\n"),
            ("src/main/java/demo/A.java", "package demo; class A {}\n"),
            (
                "src/main/java/demo/build/Kept.java",
                "package demo.build; class Kept {}\n",
            ),
        ]
        .into_iter()
        .map(|(path, text)| (path.to_owned(), text.to_owned()))
        .collect();
        let world = world(&files);
        let dir = world._state.path().join(format!("runs-{ID}"));
        fs::create_dir_all(dir.join("out")).unwrap();
        let paths = [
            "src/main/java/demo/A.java",
            "src/main/java/demo/build/Kept.java",
            "build/generated/sources/annotationProcessor/java/main/demo/A_.java",
            "sub/target/generated-sources/Gen.java",
            "out/generated/Other.java",
            "elsewhere/Unlisted.java",
        ];
        let original = artifact("", &paths);
        fs::write(dir.join(batch::ARTIFACT_PATH), &original).unwrap();
        let (pin, languages) = batch::pickup_target("scip-java").unwrap();
        let head = world.store.index_baseline().unwrap();
        let written = world
            .store
            .with_native_reader(head, |reader| {
                batch::write_batch(
                    reader,
                    &BatchSpec {
                        pin: &pin,
                        languages,
                        workspace: &world.root,
                        dir: &dir,
                        generation: batch::pickup_generation(ID),
                        snapshot: false,
                        delta: None,
                        nested: None,
                        expansions: None,
                    },
                )
            })
            .unwrap();
        let omitted = written.build_output_omitted.unwrap();
        assert_eq!(omitted.documents, 3);
        assert_eq!(omitted.directories, ["build", "target", "out"]);
        let descriptor = Descriptor::parse(&fs::read(&written.descriptor).unwrap()).unwrap();
        // The filtered copy takes the snapshot slot, which retention strips (T09).
        assert_eq!(descriptor.artifacts[0].relative_path, batch::SNAPSHOT_PATH);
        let filtered = fs::read(dir.join(batch::SNAPSHOT_PATH)).unwrap();
        assert_eq!(
            descriptor.artifacts[0].sha256,
            crate::scip_raw::sha(&filtered)
        );
        assert_eq!(descriptor.artifacts[0].byte_length, filtered.len() as u64);
        let kept: Vec<String> = super::scan_artifact(&filtered)
            .unwrap()
            .documents
            .into_iter()
            .collect();
        assert_eq!(
            kept,
            [
                "elsewhere/Unlisted.java",
                "src/main/java/demo/A.java",
                "src/main/java/demo/build/Kept.java"
            ]
        );
        // The producer's own output is left as it wrote it.
        assert_eq!(fs::read(dir.join(batch::ARTIFACT_PATH)).unwrap(), original);
        assert_eq!(descriptor.totals.covered_documents, 2);

        // Another producer's artifact is not filtered.
        let unfiltered = world
            .store
            .with_native_reader(head, |reader| {
                let dir = world._state.path().join("other");
                fs::create_dir_all(dir.join("out")).unwrap();
                fs::write(
                    dir.join(batch::ARTIFACT_PATH),
                    artifact("", &["build/x.js"]),
                )
                .unwrap();
                let (pin, languages) = batch::pickup_target("scip-typescript").unwrap();
                let error = batch::write_batch(
                    reader,
                    &BatchSpec {
                        pin: &pin,
                        languages,
                        workspace: &world.root,
                        dir: &dir,
                        generation: batch::pickup_generation(ID),
                        snapshot: false,
                        delta: None,
                        nested: None,
                        expansions: None,
                    },
                );
                Ok(error.map(|written| written.build_output_omitted))
            })
            .unwrap();
        assert!(!matches!(unfiltered, Ok(Some(_))));
    }

    #[test]
    fn a_configured_build_dir_is_read_only_when_literal() {
        let dir = |text: &str| batch::configured_build_dir(text, false);
        // The supported forms.
        assert_eq!(dir("buildDir = 'out'"), Some("out".into()));
        assert_eq!(dir("buildDir = \"out\";"), Some("out".into()));
        assert_eq!(
            dir("buildDir = file(\"gen/build\")"),
            Some("gen/build".into())
        );
        assert_eq!(
            dir("layout.buildDirectory = layout.projectDirectory.dir(\"./bin/\")"),
            Some("bin".into())
        );
        assert_eq!(
            dir("layout.buildDirectory = file('out')"),
            Some("out".into())
        );
        assert_eq!(
            dir("layout.buildDirectory.set(file('out'))"),
            Some("out".into())
        );
        assert_eq!(
            dir("layout.buildDirectory.set(layout.projectDirectory.dir(\"out\"))"),
            Some("out".into())
        );
        // A comment, an unrelated string or another variable adds nothing.
        assert_eq!(dir("// buildDir = \"ignored\""), None);
        assert_eq!(dir("plugins { id \"java\" }"), None);
        assert_eq!(dir("buildDirName = \"x\""), None);
        assert_eq!(dir("println layout.buildDirectory.get()"), None);
        assert_eq!(dir("if (buildDir == 'x') {}"), None);
        // Uncertain right-hand sides make it unreadable.
        assert_eq!(dir("buildDir = file(\"build-\" + flavor)"), None);
        assert_eq!(dir("buildDir = \"$rootDir/out\""), None);
        assert_eq!(dir("buildDir = '/abs'"), None);
        assert_eq!(dir("buildDir = '../up'"), None);
        assert_eq!(dir("buildDir \"out\""), None);
        assert_eq!(dir("layout.buildDirectory = 'out'"), None);
        // A trailing comment is not part of the line's code.
        assert_eq!(dir("buildDir = 'out' // comment"), Some("out".into()));
        // Prime2's probes: an assignment in a block comment or a triple-quoted string is not
        // code.
        assert_eq!(dir("/*\nbuildDir = \"unused\"\n*/"), None);
        assert_eq!(dir("def doc = \"\"\"\nbuildDir = \"unused\"\n\"\"\""), None);
        assert_eq!(
            dir("def doc = '''\nbuildDir = 'unused'\n'''\nbuildDir = 'out'"),
            Some("out".into())
        );
        assert_eq!(
            batch::configured_build_dir(
                "/* a /* nested */\nlayout.buildDirectory = file(\"unused\") */\nlayout.buildDirectory.set(file(\"out\"))",
                true
            ),
            Some("out".into())
        );
        assert_eq!(dir("buildDir = 'a'\nbuildDir = 'b'"), None);
        assert_eq!(dir("buildDir = 'a'\nbuildDir = 'a'"), Some("a".into()));
        let dirs = ["build".to_owned(), "out/gen".to_owned()];
        assert!(batch::under_build_output("build/A.java", &dirs));
        assert!(batch::under_build_output("m/out/gen/A.java", &dirs));
        assert!(!batch::under_build_output("builder/A.java", &dirs));
        assert!(!batch::under_build_output("src/build.java", &dirs));
    }
}

/// #1506: a Pyrefly exit of 1 counts as written only with an index that names a document. The
/// check reads top-level fields up to the first document and skips everything else unread.
#[test]
fn names_a_document_reads_only_up_to_the_first_document() {
    let tmp = tempfile::tempdir().unwrap();
    let write = |name: &str, bytes: &[u8]| {
        let path = tmp.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    };
    let mut index = scip::types::Index::new();
    let mut metadata = scip::types::Metadata::new();
    metadata.project_root = "file:///w/".into();
    index.metadata = Some(metadata).into();
    let header = index.write_to_bytes().unwrap();
    // Only the metadata, as Pyrefly leaves it when it fails after starting its index.
    assert!(!batch::names_a_document(&write("metadata.scip", &header)));
    let mut with_document = index.clone();
    let mut document = scip::types::Document::new();
    document.relative_path = "pkg/a.py".into();
    with_document.documents.push(document);
    let mut bytes = with_document.write_to_bytes().unwrap();
    assert!(batch::names_a_document(&write("document.scip", &bytes)));
    // Bytes after the first document are not read.
    bytes.extend_from_slice(&[0xff; 8]);
    assert!(batch::names_a_document(&write("trailing.scip", &bytes)));
    // The first document frame is truncated: its length runs past the end of the file.
    let mut frame = scip::types::Document::new();
    frame.relative_path = "pkg/a.py".into();
    frame.language = "python".into();
    let frame = frame.write_to_bytes().unwrap();
    let mut truncated = header.clone();
    truncated.push(0x12);
    truncated.push(frame.len() as u8);
    truncated.extend_from_slice(&frame[..frame.len() - 3]);
    assert!(!batch::names_a_document(&write(
        "truncated-document.scip",
        &truncated
    )));
    // A path field whose bytes run past its frame.
    let mut overrun = header.clone();
    overrun.extend_from_slice(&[0x12, 0x04, 0x0a, 0x08, b'p', b'k']);
    assert!(!batch::names_a_document(&write("overrun.scip", &overrun)));
    // An empty path, written explicitly, and a document without one.
    let mut empty = header.clone();
    empty.extend_from_slice(&[0x12, 0x02, 0x0a, 0x00]);
    assert!(!batch::names_a_document(&write("empty-path.scip", &empty)));
    let mut pathless = scip::types::Document::new();
    pathless.language = "python".into();
    let mut without = index.clone();
    without.documents.push(pathless);
    assert!(!batch::names_a_document(&write(
        "no-path.scip",
        &without.write_to_bytes().unwrap()
    )));
    // A path that is not UTF-8.
    let mut invalid = header.clone();
    invalid.extend_from_slice(&[0x12, 0x03, 0x0a, 0x01, 0xff]);
    assert!(!batch::names_a_document(&write("non-utf8.scip", &invalid)));
    // Other fields of the frame before its path are skipped.
    let mut later_path = header.clone();
    later_path.extend_from_slice(&[
        0x12, 0x0a, 0x22, 0x02, b'p', b'y', 0x0a, 0x04, b'a', b'.', b'p', b'y',
    ]);
    assert!(batch::names_a_document(&write(
        "later-path.scip",
        &later_path
    )));
    // Empty, missing, truncated or malformed before a document: none.
    assert!(!batch::names_a_document(&write("empty.scip", b"")));
    assert!(!batch::names_a_document(&tmp.path().join("absent.scip")));
    assert!(!batch::names_a_document(&write(
        "truncated.scip",
        &header[..header.len() - 1]
    )));
    assert!(!batch::names_a_document(&write("group.scip", &[0x0b])));
    // A document length past 64 bits (2^64 + 3) is not read as its low bits (3).
    let mut overflow = header.clone();
    overflow.extend_from_slice(&[
        0x12, 0x83, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x02,
    ]);
    overflow.extend_from_slice(&[0x0a, 0x01, b'a']);
    assert!(!batch::names_a_document(&write("overflow.scip", &overflow)));
    // The same frame with its true length names a document.
    let mut honest = header.clone();
    honest.extend_from_slice(&[0x12, 0x03, 0x0a, 0x01, b'a']);
    assert!(batch::names_a_document(&write("honest.scip", &honest)));
}

/// #1510 (supervisor ruling, and trellisbot 4799459232): in a Groovy script any `/` in code makes
/// it uncertain, so no configured `buildDir` is inferred and only `build/` and `target/` are
/// dropped.
#[test]
fn a_groovy_slash_in_code_disables_the_build_dir() {
    let active = "buildDir = 'out'\n";
    for prefix in [
        // trellisbot's and Prime2's probes.
        "def example = $/\nbuildDir = 'archived'\n/$\n",
        "def sample = /\nbuildDir = 'unused'\n/\n",
        "def x = /* note */ /\nbuildDir = 'unused'\nend/\n",
        "def f() { return /\nbuildDir = 'unused'\nend/ }\n",
        "def s = $/ a $/$ buildDir = 'unused' /$\n",
        // Prime2: `$//` and `$/*` open dollar-slashy strings, not comments.
        "def x = $//\nbuildDir = 'unused'\nJavaLanguageVersion.of(17)\nend'/$\n",
        "def x = $/* text */\nbuildDir = 'unused'\nJavaLanguageVersion.of(17)\nend'/$\n",
        // Division, intentionally uncertain too.
        "def half = total / 2\n",
    ] {
        assert_eq!(
            batch::configured_build_dir(&format!("{prefix}{active}"), false),
            None,
            "{prefix}"
        );
    }
    // Slashes in comments and ordinary strings are not code.
    assert_eq!(
        batch::configured_build_dir(
            "// a/b\n/* c/d */\ndef p = 'e/f'\nbuildDir = 'out'\n",
            false
        ),
        Some("out".into())
    );
    // Kotlin has no slashy strings.
    assert_eq!(
        batch::configured_build_dir(
            "val half = total / 2\nlayout.buildDirectory.set(file(\"out\"))\n",
            true
        ),
        Some("out".into())
    );
}
