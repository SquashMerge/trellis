//! Trellis-written batches (#21): the generated import path reads a private generation
//! directory, binds to its own project-root spellings, records its provenance, and cannot be
//! reached by an external caller. A run's batch is proven in-process (`stage_batch` plus
//! publication under a temporary cache); the daemon-level cases use an owner pickup.
#![cfg(feature = "test-support")]
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::{Output, Stdio},
    sync::{Arc, atomic::AtomicBool},
};
use tempfile::{Builder, TempDir};
use trellis::expansions::ValidatedSidecar;
use trellis::{
    indexer::{IndexOptions, index_workspace_bundle},
    model::IndexPin,
    producer::{
        TrustProfile,
        batch::{self, BatchSpec},
        detect::{Resolution, Verification},
        profiles::{self, Target},
        state::StateDir,
    },
    semantic_batch::{
        BatchCounters, BatchLimits, LookupBudget, StageInput, StageOwner,
        descriptor::{Descriptor, GenerationOrigin},
        stage_batch,
    },
    semantic_import::{DestinationMutations, join_staged},
    store::{
        Store,
        topology::{TopologyRoots, WorkspaceIdentity},
    },
};

use crate::support;
use support::{Checkout, cache_dir, data_dir, native_watcher, start_checkout, state_dir};

use crate::semantic_batch_support;
use semantic_batch_support::{
    BatchFixture, DocSpec, edit_descriptor, edit_scip, uniform_workspace,
};

const LANGUAGES: [&str; 4] = ["java", "rust", "python", "javascript"];
const RUN_ID: &str = "0123456789abcdef0123456789abcdef";
const OTHER_ID: &str = "fedcba9876543210fedcba9876543210";

fn workspace(root: &Path) {
    uniform_workspace(root, &LANGUAGES, 2);
    fs::write(root.join(".gitignore"), ".trellis-semantic-batch*/\n").unwrap();
}

/// Documents of `producer` whose coverage is selected and complete at `pin`. A batch whose
/// re-authentication failed on reuse leaves rows selected as `failed` instead.
fn complete_documents(store: &Store, pin: IndexPin, producer: &str) -> usize {
    store
        .semantic_at(pin)
        .unwrap()
        .coverage
        .iter()
        .filter(|row| {
            row.producer_id == producer
                && row.selected
                && row.state == trellis::semantic_evidence::CoverageState::Complete
        })
        .count()
}

fn file_uri(path: &Path) -> String {
    format!("file://{}", path.display())
}

// ---------------------------------------------------------------------------------------
// In-process: a trellisRun batch under a temporary cache.
// ---------------------------------------------------------------------------------------

struct Inproc {
    _state: TempDir,
    _workspace: TempDir,
    root: PathBuf,
    store: Store,
    cancel: Arc<AtomicBool>,
}

fn inproc() -> Inproc {
    inproc_in(workspace, |_| {})
}

/// A published checkout of the files `setup` writes, whose native artifact is as `measured`
/// changes it.
fn inproc_in(
    setup: impl FnOnce(&Path),
    measured: impl FnOnce(&mut trellis::native_evidence::Artifact),
) -> Inproc {
    let state = tempfile::tempdir().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    setup(&root);
    let store = Store::open_for_tests(state.path(), &root).unwrap();
    let world = Inproc {
        _state: state,
        _workspace: temp,
        root,
        store,
        cancel: Arc::new(AtomicBool::new(false)),
    };
    world.publish_native_with(measured);
    world
}

impl Inproc {
    fn publish_native_with(&self, measured: impl FnOnce(&mut trellis::native_evidence::Artifact)) {
        let (graph, mut native, capture) = index_workspace_bundle(
            &IndexOptions::new(self.root.clone()),
            self.store.root_id(),
            &self.cancel,
            |_| {},
        )
        .unwrap();
        measured(&mut native);
        let leader = self.store.publication_for_tests().unwrap();
        self.store
            .publish_native(
                &graph,
                &capture,
                &native,
                &leader,
                self.store.index_baseline().unwrap(),
                &self.cancel,
            )
            .unwrap();
    }

    /// Publishes the current workspace as a native recovery publication, which rejoins every
    /// selected batch over the new revision.
    fn republish_with_rejoin(&self) {
        let (graph, native, capture) = index_workspace_bundle(
            &IndexOptions::new(self.root.clone()),
            self.store.root_id(),
            &self.cancel,
            |_| {},
        )
        .unwrap();
        let leader = self.store.publication_for_tests().unwrap();
        self.store
            .publish_native_recovery_for_tests(&graph, &capture, &native, &leader, &self.cancel)
            .unwrap();
        drop(leader);
        // Native N first, then the bounded semantic S the checkout worker would run.
        self.store
            .catch_up_semantic_for_tests(&self.cancel)
            .unwrap();
    }

    fn state(&self) -> StateDir {
        let (roots, identity) = self.store.state_topology();
        StateDir::open(roots, identity).unwrap()
    }

    fn index_db(&self) -> PathBuf {
        let (roots, identity) = self.store.state_topology();
        roots.index_db(identity)
    }

    /// The synthetic stub's artifact over the javascript documents, with `project_root`.
    fn artifact(&self, project_root: &str) -> Vec<u8> {
        let mut fixture = BatchFixture::from_published(&self.index_db(), &self.root).synthetic();
        let docs = fixture.paths("javascript");
        fixture.artifact("javascript", docs.clone());
        let bytes = fixture.scip_bytes("javascript", &docs);
        edit_scip(&bytes, |index| {
            index.metadata.as_mut().unwrap().project_root = project_root.into();
        })
    }

    /// Writes a run directory holding `artifact` and the stub's batch written for it. Returns
    /// the canonical run directory, the descriptor and its digest.
    fn write_run(
        &self,
        id: &str,
        artifact: impl FnOnce(&str) -> Vec<u8>,
    ) -> anyhow::Result<(PathBuf, PathBuf, String)> {
        let row = profiles::row(Target::Stub, TrustProfile::Restricted)?;
        self.write_run_of(row, &["javascript"], id, artifact)
    }

    /// `write_run` for the producer and trust profile of `row`, as a run that resolved and
    /// verified it writes its batch.
    fn write_run_of(
        &self,
        row: profiles::Row,
        languages: &[&str],
        id: &str,
        artifact: impl FnOnce(&str) -> Vec<u8>,
    ) -> anyhow::Result<(PathBuf, PathBuf, String)> {
        self.write_run_with(row, languages, id, artifact, |_| None)
    }

    /// `write_run_of`, with the validated sidecar `handed_off` gives for the run directory once
    /// the artifact is there, as a resident use hands its output off before the batch is
    /// written.
    fn write_run_with(
        &self,
        row: profiles::Row,
        languages: &[&str],
        id: &str,
        artifact: impl FnOnce(&str) -> Vec<u8>,
        handed_off: impl FnOnce(&Path) -> Option<ValidatedSidecar>,
    ) -> anyhow::Result<(PathBuf, PathBuf, String)> {
        self.write_run_delta(row, languages, id, artifact, handed_off, None)
    }

    /// `write_run_with`, as a delta that re-emits the named documents on the selected base.
    fn write_run_delta(
        &self,
        row: profiles::Row,
        languages: &[&str],
        id: &str,
        artifact: impl FnOnce(&str) -> Vec<u8>,
        handed_off: impl FnOnce(&Path) -> Option<ValidatedSidecar>,
        reemitted: Option<&[&str]>,
    ) -> anyhow::Result<(PathBuf, PathBuf, String)> {
        let state = self.state();
        let dir = fs::canonicalize(state.create_run_dir(id).unwrap()).unwrap();
        let worktree = StageInput::generated(&self.root, GenerationOrigin::TrellisRun, id, &dir)?
            .project_roots[0]
            .clone();
        fs::create_dir(dir.join("out")).unwrap();
        fs::write(dir.join(batch::ARTIFACT_PATH), artifact(&worktree)).unwrap();
        let handoff = handed_off(&dir);
        let pin = row.target.pin().unwrap();
        let resolution = Resolution {
            launcher: "/stub".into(),
            verification: Verification {
                method: "testStub",
                observed: String::new(),
            },
            node: None,
            java: None,
            java_home: None,
            build_tool: None,
            rustup: None,
            python3: None,
            site_packages: None,
        };
        let table = profiles::run_generation(&row, &resolution);
        let head = self.store.index_baseline()?;
        let delta = reemitted.map(|paths| {
            let (sha, revision) = self
                .store
                .head_selection_base_identity(&pin.name)
                .unwrap()
                .expect("a selected base");
            batch::DeltaSpec {
                base: trellis::batch_descriptor::DeltaBase {
                    base_descriptor_sha256: sha,
                    base_source_revision: revision,
                },
                reemitted: paths.iter().map(|path| (*path).to_owned()).collect(),
                base_expansions: true,
            }
        });
        let written = self.store.with_native_reader(head, |reader| {
            batch::write_batch(
                reader,
                &BatchSpec {
                    pin: &pin,
                    languages,
                    workspace: &self.root,
                    dir: &dir,
                    generation: batch::run_generation(&table, GenerationOrigin::TrellisRun, id),
                    snapshot: false,
                    delta,
                    nested: None,
                    expansions: Some(batch::Expansions {
                        root: handoff.as_ref(),
                        budget: trellis::expansions::Budget::of(&BatchLimits::PRODUCTION),
                    }),
                },
            )
        })?;
        Ok((dir, written.descriptor, written.descriptor_sha256))
    }

    /// rust-analyzer's artifact over the rust documents, bound to `project_root` and
    /// reporting `version`.
    fn rust_artifact(&self, project_root: &str, version: &str) -> Vec<u8> {
        let fixture =
            BatchFixture::from_published(&self.index_db(), &self.root).reference("rust-analyzer");
        let bytes = fixture.scip_bytes("rust", &fixture.paths("rust"));
        edit_scip(&bytes, |index| {
            let metadata = index.metadata.as_mut().unwrap();
            metadata.project_root = project_root.into();
            metadata.tool_info.as_mut().unwrap().version = version.into();
        })
    }

    /// A rust-analyzer run's batch for an artifact reporting `version`.
    fn write_rust_run(&self, id: &str, version: &str) -> (PathBuf, PathBuf, String) {
        let row = profiles::row(
            Target::Real(trellis::producer::ProducerName::RustAnalyzer),
            TrustProfile::Trusted,
        )
        .unwrap();
        self.write_run_of(row, &["rust"], id, |worktree| {
            self.rust_artifact(worktree, version)
        })
        .unwrap()
    }

    fn descriptor(path: &Path) -> Descriptor {
        Descriptor::parse(&fs::read(path).unwrap()).unwrap()
    }

    fn stage(
        &self,
        input: &StageInput,
        descriptor: &Path,
        sha: &str,
    ) -> anyhow::Result<trellis::semantic_batch::AdmittedBatch> {
        stage_batch(
            &self.store,
            input,
            StageOwner {
                request_id: "request-1",
                incarnation: "claim-1",
            },
            descriptor,
            sha,
            &BatchLimits::PRODUCTION,
            &mut BatchCounters::default(),
            &self.cancel,
        )
    }

    /// Admits, joins and publishes a run's batch.
    fn publish_run(&self, id: &str, dir: &Path, descriptor: &Path, sha: &str) -> IndexPin {
        let input =
            StageInput::generated(&self.root, GenerationOrigin::TrellisRun, id, dir).unwrap();
        let mut admitted = self.stage(&input, descriptor, sha).unwrap();
        let limits = BatchLimits::PRODUCTION;
        let joined = join_staged(
            &mut admitted,
            &self.store,
            self.store.index_baseline().unwrap(),
            &limits,
            &mut LookupBudget::new(&limits),
            &mut BatchCounters::default(),
            DestinationMutations::default(),
            &self.cancel,
        )
        .unwrap();
        let leader = self.store.publication_for_tests().unwrap();
        self.store
            .publish_semantic_batch(
                &joined,
                admitted.stage_mut(),
                joined.destination_pin(),
                &leader,
                &self.cancel,
            )
            .unwrap()
    }

    /// The `(generationId, projectRoot)` of every batch selected at `pin`.
    fn selected(&self, pin: IndexPin) -> Vec<(String, String)> {
        self.store
            .selected_raw_inputs_at(pin)
            .unwrap()
            .into_iter()
            .map(|batch| {
                (
                    batch.descriptor.generation.unwrap().generation_id,
                    batch.descriptor.metadata.project_root,
                )
            })
            .collect()
    }
}

#[test]
fn generated_batch_imports_from_private_run_dir() {
    let world = inproc();
    let before = support::workspace_tree_digest(&world.root);
    let (dir, descriptor, sha) = world
        .write_run(RUN_ID, |worktree| world.artifact(worktree))
        .unwrap();
    let state = fs::canonicalize(world.state().path()).unwrap();
    assert!(
        dir.starts_with(&state),
        "the run directory is private state"
    );
    assert!(!dir.starts_with(&world.root), "and outside the workspace");

    // The same descriptor is not an external import: it lies outside the workspace, and it
    // names a generation.
    let external = StageInput::external(&world.root).unwrap();
    let refused = world
        .stage(&external, &descriptor, &sha)
        .err()
        .expect("an external import of a run batch is refused");
    assert!(
        format!("{refused:#}").contains("role outside root"),
        "{refused:#}"
    );

    let published = world.publish_run(RUN_ID, &dir, &descriptor, &sha);
    assert_eq!(world.store.index_baseline().unwrap(), published);
    assert_eq!(world.selected(published).len(), 1);
    assert_eq!(world.selected(published)[0].0, RUN_ID);
    assert!(
        world
            .store
            .semantic_batch_report_at(published, &sha)
            .unwrap()
            .is_some()
    );
    let batches = world.store.selected_raw_inputs_at(published).unwrap();
    assert_eq!(batches[0].producer_id, "trellis-synthetic-scip");
    assert_eq!(
        support::workspace_tree_digest(&world.root),
        before,
        "nothing was written into the workspace"
    );
}

#[test]
fn generated_batch_projectroot_spellings() {
    let world = inproc();
    let mut seen = 0;
    for (n, trailing) in [false, true].into_iter().enumerate() {
        let id = format!("{n:032x}");
        let (dir, descriptor, sha) = world
            .write_run(&id, |worktree| {
                world.artifact(&format!("{worktree}{}", if trailing { "/" } else { "" }))
            })
            .unwrap();
        let retained = Descriptor::parse(&fs::read(&descriptor).unwrap()).unwrap();
        assert_eq!(retained.metadata.project_root.ends_with('/'), trailing);
        let input =
            StageInput::generated(&world.root, GenerationOrigin::TrellisRun, &id, &dir).unwrap();
        assert!(
            input
                .project_roots
                .contains(&retained.metadata.project_root)
        );
        world.stage(&input, &descriptor, &sha).unwrap();
        seen += 1;
    }
    assert_eq!(seen, 2);

    // An empty artifact root is written as the bare worktree spelling.
    let (_, descriptor, _) = world.write_run(OTHER_ID, |_| world.artifact("")).unwrap();
    let retained = Descriptor::parse(&fs::read(&descriptor).unwrap()).unwrap();
    assert!(retained.metadata.project_root.ends_with("/worktree"));

    // Any other spelling fails the writer, and a hand-edited descriptor fails admission.
    let first = format!("{:032x}", 0);
    let error = world
        .write_run("11111111111111111111111111111111", |worktree| {
            world.artifact(&format!("{worktree}//"))
        })
        .unwrap_err();
    assert_eq!(error.to_string(), "producer_output_invalid: project root");
    let dir = fs::canonicalize(world.state().run_dir(&first).unwrap()).unwrap();
    let descriptor = dir.join("batch/descriptor.json");
    let (edited, sha) = edit_descriptor(&descriptor, |value| {
        value["metadata"]["projectRoot"] = json!("file:///elsewhere/worktree");
    });
    let input =
        StageInput::generated(&world.root, GenerationOrigin::TrellisRun, &first, &dir).unwrap();
    let refused = world
        .stage(&input, &edited, &sha)
        .err()
        .expect("an unadmitted project root is refused");
    assert!(
        format!("{refused:#}").contains("metadata binding"),
        "{refused:#}"
    );

    // A pickup binds to the workspace, bare or with a trailing slash; a run spelling is not one.
    let pickup = StageInput::generated(
        &world.root,
        GenerationOrigin::OwnerPickup,
        RUN_ID,
        &world.state().path().join("pickups"),
    )
    .unwrap();
    let uri = file_uri(&world.root);
    assert_eq!(pickup.project_roots, [uri.clone(), format!("{uri}/")]);
}

#[test]
fn generated_run_batch_reuse_rebinds_with_retained_project_root() {
    for (n, trailing) in [false, true].into_iter().enumerate() {
        let world = inproc();
        let id = format!("{:032x}", n + 1);
        let (dir, descriptor, sha) = world
            .write_run(&id, |worktree| {
                world.artifact(&format!("{worktree}{}", if trailing { "/" } else { "" }))
            })
            .unwrap();
        let published = world.publish_run(&id, &dir, &descriptor, &sha);
        let retained = world.selected(published);
        assert_eq!(retained.len(), 1);
        assert_eq!(retained[0].0, id);
        assert_eq!(retained[0].1.ends_with('/'), trailing);
        assert!(
            world
                .store
                .semantic_batch_report_at(published, &sha)
                .unwrap()
                .is_some()
        );

        // An unrelated native publication re-authenticates the stored batch against its
        // retained project root. The synthetic producer always takes the FULL path.
        fs::write(
            world.root.join("rust/u00000.rs"),
            "fn u00000() { other(); }\n",
        )
        .unwrap();
        world.republish_with_rejoin();
        let head = world.store.index_baseline().unwrap();
        assert!(head.index_revision > published.index_revision);
        assert_eq!(
            world.selected(head),
            retained,
            "the batch with root spelling trailing={trailing} was dropped on reuse"
        );
        assert_eq!(
            complete_documents(&world.store, head, "trellis-synthetic-scip"),
            complete_documents(&world.store, published, "trellis-synthetic-scip"),
            "reuse failed to re-authenticate the batch with root spelling trailing={trailing}"
        );
        assert!(complete_documents(&world.store, head, "trellis-synthetic-scip") > 0);
    }
}

/// What the `x86_64-unknown-linux-gnu` rust-analyzer 1.98.1 prints for its version (#1126); the
/// pin's text is the `aarch64-apple-darwin` binary's, with an eight-character commit hash.
const LINUX_RUST_ANALYZER: &str = "1.98.1 (48a229c 2026-09-01)";

fn rust_analyzer_pin() -> trellis::scip_admission::PinnedProducer {
    trellis::scip_admission::pinned_producer_by_id("rust-analyzer").unwrap()
}

/// #1126: a run's executable is verified against the hash pinned for its target, and the batch
/// records the version that executable reported. One that reports a text other than the pin's
/// imports, publishes under the reported version and is re-authenticated on reuse.
#[test]
fn run_batch_records_the_version_its_hash_verified_binary_reports() {
    let world = inproc();
    let pin = rust_analyzer_pin();
    assert_ne!(pin.version, LINUX_RUST_ANALYZER);
    let (dir, descriptor, sha) = world.write_rust_run(RUN_ID, LINUX_RUST_ANALYZER);
    // On main this admission is the refusal of #1126: `invalid_artifact: tool binding`.
    let published = world.publish_run(RUN_ID, &dir, &descriptor, &sha);
    let written = Inproc::descriptor(&descriptor);
    assert_eq!(written.producer.version, LINUX_RUST_ANALYZER);
    assert_eq!(
        written.producer.executable_hash, pin.executable_hash,
        "the hash pinned for the host target is unchanged"
    );
    let documents = complete_documents(&world.store, published, "rust-analyzer");
    assert!(documents > 0);
    let versions = |at: IndexPin| -> Vec<String> {
        let semantic = world.store.semantic_at(at).unwrap();
        semantic
            .provenance
            .iter()
            .filter(|proof| proof.producer_id == "rust-analyzer")
            .filter_map(|proof| Some(proof.basis.as_ref()?.producer_version.clone()))
            .chain(
                semantic
                    .producers
                    .iter()
                    .filter(|producer| producer.id == "rust-analyzer")
                    .map(|producer| producer.version.clone()),
            )
            .collect()
    };
    assert!(!versions(published).is_empty());
    assert!(
        versions(published)
            .iter()
            .all(|version| version == LINUX_RUST_ANALYZER),
        "{:?}",
        versions(published)
    );

    // An unrelated native publication reuses the stored batch, which is checked against the
    // pin again.
    fs::write(
        world.root.join("java/u00000.java"),
        "class u00000 { void unrelated() {} }\n",
    )
    .unwrap();
    world.republish_with_rejoin();
    let head = world.store.index_baseline().unwrap();
    assert!(head.index_revision > published.index_revision);
    assert_eq!(
        world.selected(head).len(),
        1,
        "the batch was dropped on reuse"
    );
    assert_eq!(
        complete_documents(&world.store, head, "rust-analyzer"),
        documents,
        "reuse failed to re-authenticate the batch"
    );
    assert!(
        versions(head)
            .iter()
            .all(|version| version == LINUX_RUST_ANALYZER)
    );
}

/// On the reference host the binary reports the pin's own text, so the descriptor a run writes
/// is the one it wrote before #1126; an artifact that reports no version records the pin's too.
#[test]
fn run_batch_of_a_binary_reporting_the_pin_text_records_the_pin_text() {
    let world = inproc();
    let pin = rust_analyzer_pin();
    let (dir, descriptor, sha) = world.write_rust_run(RUN_ID, &pin.version);
    assert_eq!(
        Inproc::descriptor(&descriptor).check_producer().unwrap(),
        pin
    );
    let published = world.publish_run(RUN_ID, &dir, &descriptor, &sha);
    assert!(complete_documents(&world.store, published, "rust-analyzer") > 0);

    let (_, descriptor, _) = world.write_rust_run(OTHER_ID, "");
    assert_eq!(
        Inproc::descriptor(&descriptor).producer.version,
        pin.version
    );
}

/// The reported version is the producer's output: one a descriptor cannot record is refused
/// before any batch is written.
#[test]
fn run_batch_refuses_a_reported_version_it_cannot_record() {
    let world = inproc();
    let row = profiles::row(
        Target::Real(trellis::producer::ProducerName::RustAnalyzer),
        TrustProfile::Trusted,
    )
    .unwrap();
    for (n, version) in ["1".repeat(129), "1.98.1\n(48a229c)".to_owned()]
        .iter()
        .enumerate()
    {
        let refused = world
            .write_run_of(row, &["rust"], &format!("{:032x}", n + 1), |worktree| {
                world.rust_artifact(worktree, version)
            })
            .unwrap_err();
        assert_eq!(refused.to_string(), "producer_output_invalid: tool version");
    }
}

/// A batch Trellis did not run keeps the tool binding: its descriptor must carry the pin's
/// text, and an artifact reporting another version is refused.
#[test]
fn batch_trellis_did_not_run_still_binds_the_tool_version_to_the_pin() {
    let world = inproc();
    let tool_binding = |error: anyhow::Error| {
        assert!(
            matches!(
                error.downcast_ref::<trellis::scip_admission::ScipCaptureError>(),
                Some(trellis::scip_admission::ScipCaptureError::InvalidArtifact(reason))
                    if reason == "tool binding"
            ),
            "{error:#}"
        );
    };

    // External: the submitter's descriptor and artifact, under the workspace.
    let mut fixture =
        BatchFixture::from_published(&world.index_db(), &world.root).reference("rust-analyzer");
    let docs = fixture.paths("rust");
    let ordinal = fixture.artifact("rust", docs.clone());
    let bytes = edit_scip(&fixture.scip_bytes("rust", &docs), |index| {
        let metadata = index.metadata.as_mut().unwrap();
        metadata.tool_info.as_mut().unwrap().version = LINUX_RUST_ANALYZER.into();
    });
    fixture.override_artifact_raw(ordinal, bytes);
    let batch_dir = world.root.join(".trellis-semantic-batch");
    let (descriptor, sha) = fixture.write(&batch_dir);
    let external = StageInput::external(&world.root).unwrap();
    tool_binding(world.stage(&external, &descriptor, &sha).err().unwrap());
    // Declaring the reported text itself is not the pin.
    let (descriptor, sha) = edit_descriptor(&descriptor, |value| {
        value["producer"]["version"] = json!(LINUX_RUST_ANALYZER);
    });
    let refused = world.stage(&external, &descriptor, &sha).err().unwrap();
    assert!(
        format!("{refused:#}").contains("producer profile pin"),
        "{refused:#}"
    );

    // An owner pickup: Trellis writes the descriptor, but ran and verified nothing.
    let state = world.state();
    let dir = fs::canonicalize(state.create_run_dir(RUN_ID).unwrap()).unwrap();
    fs::create_dir(dir.join("out")).unwrap();
    let workspace_uri = file_uri(&world.root);
    fs::write(
        dir.join(batch::ARTIFACT_PATH),
        world.rust_artifact(&workspace_uri, LINUX_RUST_ANALYZER),
    )
    .unwrap();
    let pin = rust_analyzer_pin();
    let head = world.store.index_baseline().unwrap();
    let written = world
        .store
        .with_native_reader(head, |reader| {
            batch::write_batch(
                reader,
                &BatchSpec {
                    pin: &pin,
                    languages: &["rust"],
                    workspace: &world.root,
                    dir: &dir,
                    generation: batch::pickup_generation(RUN_ID),
                    snapshot: false,
                    delta: None,
                    nested: None,
                    expansions: None,
                },
            )
        })
        .unwrap();
    assert_eq!(
        Inproc::descriptor(&written.descriptor).producer.version,
        pin.version
    );
    let pickup =
        StageInput::generated(&world.root, GenerationOrigin::OwnerPickup, RUN_ID, &dir).unwrap();
    tool_binding(
        world
            .stage(&pickup, &written.descriptor, &written.descriptor_sha256)
            .err()
            .unwrap(),
    );
}

/// The test stub is not verified by hash, so its run still records the pin's version and an
/// artifact reporting another is refused.
#[test]
fn run_batch_of_an_unverified_executable_still_binds_the_tool_version_to_the_pin() {
    let world = inproc();
    let (dir, descriptor, sha) = world
        .write_run(RUN_ID, |worktree| {
            edit_scip(&world.artifact(worktree), |index| {
                let metadata = index.metadata.as_mut().unwrap();
                metadata.tool_info.as_mut().unwrap().version = "0.0.0-not-the-pin".into();
            })
        })
        .unwrap();
    assert_eq!(
        Inproc::descriptor(&descriptor).producer.version,
        Target::Stub.pin().unwrap().version
    );
    let input =
        StageInput::generated(&world.root, GenerationOrigin::TrellisRun, RUN_ID, &dir).unwrap();
    let refused = world.stage(&input, &descriptor, &sha).err().unwrap();
    assert!(
        format!("{refused:#}").contains("tool binding"),
        "{refused:#}"
    );
}

// ---------------------------------------------------------------------------------------
// Daemon level: owner pickup, external callers and the strict basis rule.
// ---------------------------------------------------------------------------------------

struct World {
    checkout: Checkout,
    store: Store,
    index_db: PathBuf,
}

fn world(env: &[(String, String)]) -> World {
    world_in(workspace, env)
}

fn world_in(setup: fn(&Path), env: &[(String, String)]) -> World {
    let checkout = start_checkout(setup, env);
    let roots =
        TopologyRoots::isolated_for_tests(cache_dir(&checkout.home), data_dir(&checkout.home));
    let identity = WorkspaceIdentity::discover(Some(&checkout.root), &checkout.root).unwrap();
    let index_db = roots.index_db(&identity);
    drop(identity);
    // The fixture daemon start_checkout launched can hold admission here (#712).
    let store = trellis::testing::retry_admission(|| {
        Store::open(
            roots.clone(),
            WorkspaceIdentity::discover(Some(&checkout.root), &checkout.root)?,
        )
    });
    World {
        checkout,
        store,
        index_db,
    }
}

impl World {
    fn head(&self) -> IndexPin {
        self.store.index_baseline().unwrap()
    }

    fn java_artifact(&self, project_root: Option<String>) -> PathBuf {
        self.reference_artifact("scip-java", "java", project_root)
    }

    fn reference_artifact(
        &self,
        producer: &str,
        language: &str,
        project_root: Option<String>,
    ) -> PathBuf {
        let fixture =
            BatchFixture::from_published(&self.index_db, &self.checkout.root).reference(producer);
        let docs = fixture.paths(language);
        let bytes = fixture.scip_bytes(language, &docs);
        let bytes = match project_root {
            Some(root) => edit_scip(&bytes, |index| {
                index.metadata.as_mut().unwrap().project_root = root;
            }),
            None => bytes,
        };
        let path = self
            .checkout
            .temp
            .path()
            .join(format!("artifact-{}.scip", fixture.source_count()));
        fs::write(&path, bytes).unwrap();
        path
    }

    fn pickup_command(&self, artifact: &Path) -> std::process::Command {
        self.pickup_command_for("scip-java", artifact)
    }

    fn pickup_command_for(&self, producer: &str, artifact: &Path) -> std::process::Command {
        let mut command = self.checkout.cli();
        command
            .args(["producer", "pickup", "--producer", producer, "--workspace"])
            .arg(&self.checkout.root)
            .arg("--artifact")
            .arg(artifact);
        command
    }

    fn pickup(&self, artifact: &Path) -> (Output, Value) {
        let output = self.pickup_command(artifact).output().unwrap();
        let reply = serde_json::from_slice(&output.stdout).unwrap_or(Value::Null);
        (output, reply)
    }

    fn batches(&self) -> i64 {
        self.store
            .with_index_read_for_tests(|db| {
                Ok(
                    db.query_row("SELECT COUNT(*) FROM semantic_raw_batches", [], |r| {
                        r.get(0)
                    })?,
                )
            })
            .unwrap()
    }

    fn queue(&self) -> Vec<(String, String, Option<String>)> {
        let db = rusqlite::Connection::open_with_flags(
            self.store.request_db_path(),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        db.prepare("SELECT id,state,error_code FROM requests ORDER BY seq")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
    }
}

#[test]
fn generation_recorded_in_retained_descriptor() {
    let world = world(&[]);
    let artifact = world.java_artifact(None);
    let (output, reply) = world.pickup(&artifact);
    crate::child::assert_cli_success(&output, format_args!("{reply}"));
    let head = world.head();
    let descriptor_bytes: Vec<u8> = world
        .store
        .with_index_read_for_tests(|db| {
            Ok(db.query_row(
                "SELECT descriptor_bytes FROM semantic_raw_batches",
                [],
                |row| row.get(0),
            )?)
        })
        .unwrap();
    let descriptor = Descriptor::parse(&descriptor_bytes).unwrap();
    let generation = descriptor.generation.clone().expect("generation recorded");
    assert_eq!(generation.origin, GenerationOrigin::OwnerPickup);
    assert_eq!(generation.generation_id.len(), 32);
    assert_eq!(
        generation,
        batch::pickup_generation(&generation.generation_id),
        "a pickup observes nothing and asserts every component"
    );
    assert_eq!(generation.trust_profile, None);
    assert!(generation.runtime.is_empty());
    let sha = reply["report"]["descriptorSha256"].as_str().unwrap();
    assert!(
        world
            .store
            .semantic_batch_report_at(head, sha)
            .unwrap()
            .is_some()
    );
}

fn external_batch(world: &World) -> (PathBuf, String) {
    let mut fixture =
        BatchFixture::from_published(&world.index_db, &world.checkout.root).synthetic();
    for language in LANGUAGES {
        let docs = fixture.paths(language);
        fixture.artifact(language, docs);
    }
    fixture.write(&world.checkout.root.join(".trellis-semantic-batch-0"))
}

fn import(world: &World, descriptor: &Path, sha: &str) -> Output {
    world
        .checkout
        .cli()
        .args(["semantic", "import", "--workspace"])
        .arg(&world.checkout.root)
        .arg("--batch")
        .arg(descriptor)
        .args(["--batch-sha256", sha])
        .output()
        .unwrap()
}

#[test]
fn external_import_cannot_claim_generation() {
    let world = world(&[]);
    let (descriptor, _) = external_batch(&world);
    let before = world.head();
    for (origin, id) in [("trellisRun", RUN_ID), ("ownerPickup", RUN_ID)] {
        let (edited, sha) = edit_descriptor(&descriptor, |value| {
            value["generation"] = json!({
                "origin": origin, "generationId": id,
                "trustProfile": null, "runtime": [],
                "observed": [],
                "asserted": ["source","config","dependencyManifests","producerVersion",
                    "producerExecutable","runtime","externalInputs"],
            });
        });
        let output = import(&world, &edited, &sha);
        assert!(!output.status.success(), "{origin} was accepted");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("invalid_request: request ")
                && stderr.contains(" failed: generation origin"),
            "{stderr}"
        );
    }
    assert_eq!(world.batches(), 0);
    assert_eq!(world.head().index_generation, before.index_generation);
    // The key is required (owner ruling 2026-10-30, #21): without it the descriptor is not
    // closed, and nothing is published.
    let (absent, sha) = edit_descriptor(&descriptor, |value| {
        value.as_object_mut().unwrap().remove("generation");
    });
    let output = import(&world, &absent, &sha);
    assert!(!output.status.success(), "a descriptor without generation");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("closed descriptor"), "{stderr}");
    assert_eq!(world.batches(), 0);
    // The same batch with a null generation imports.
    let (plain, sha) = edit_descriptor(&descriptor, |value| {
        value["generation"] = Value::Null;
    });
    let output = import(&world, &plain, &sha);
    crate::child::assert_cli_success(&output, "output");
    assert_eq!(world.batches(), 1);
}

#[test]
fn external_import_outside_workspace_still_refused() {
    let world = world(&[]);
    let (descriptor, sha) = external_batch(&world);
    let batch_dir = descriptor.parent().unwrap().to_owned();
    let state = state_dir(&world.checkout);
    let private = state.join("runs").join(RUN_ID);
    fs::create_dir_all(&private).unwrap();
    let moved = private.join("batch");
    fs::rename(&batch_dir, &moved).unwrap();
    let before = world.queue();
    let output = import(&world, &moved.join("descriptor.json"), &sha);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("invalid_request: role outside root"),
        "{stderr}"
    );
    assert_eq!(world.queue(), before, "nothing was queued");
    assert_eq!(world.batches(), 0);
}

#[test]
fn external_op_cannot_set_origin() {
    use trellis::daemon::protocol;
    let world = world(&[]);
    let (descriptor, sha) = external_batch(&world);
    let before = world.queue();
    let descriptor = descriptor.display().to_string();
    for extra in [
        json!({"origin": "trellisRun", "generationId": RUN_ID}),
        json!({"origin": "ownerPickup", "generationId": RUN_ID}),
        json!({"origin": "external"}),
        json!({"generationId": RUN_ID}),
    ] {
        let mut args = json!({"version": 2, "descriptor": descriptor, "descriptorSha256": sha});
        args.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let socket = trellis::daemon::SocketPaths::new(&data_dir(&world.checkout.home)).socket;
        let mut stream = UnixStream::connect(socket).unwrap();
        protocol::write_frame(
            &mut stream,
            &protocol::Request {
                id: 91,
                operation: "semantic_import".into(),
                payload: json!({"workspace": world.checkout.root, "args": args}),
            },
        )
        .unwrap();
        let reply: protocol::Reply = protocol::read_frame(&mut stream).unwrap();
        assert!(
            reply.payload["error"]
                .as_str()
                .is_some_and(|error| error.contains("invalid_request")),
            "{args}: {reply:?}"
        );
    }
    assert_eq!(
        world.queue(),
        before,
        "no refused frame created a queue row"
    );
    // The command line cannot express an origin either.
    let output = world
        .checkout
        .cli()
        .args(["semantic", "import", "--origin", "trellisRun"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert_eq!(world.queue(), before);
}

#[test]
fn generated_import_failure_publishes_nothing() {
    let world = world(&[]);
    let good = world.java_artifact(None);
    let bad = world.checkout.temp.path().join("bad.scip");
    fs::write(
        &bad,
        edit_scip(&fs::read(&good).unwrap(), |index| {
            index
                .metadata
                .as_mut()
                .unwrap()
                .tool_info
                .as_mut()
                .unwrap()
                .name = "someone-else".into();
        }),
    )
    .unwrap();
    let before = world.head();
    let (output, reply) = world.pickup(&bad);
    assert!(!output.status.success());
    assert_eq!(reply["state"], "failed");
    assert!(
        reply["errorCode"]
            .as_str()
            .unwrap()
            .starts_with("invalid_artifact"),
        "{reply}"
    );
    assert_eq!(world.head(), before, "the head did not move");
    assert_eq!(world.batches(), 0);
    assert!(
        world
            .store
            .selected_raw_inputs_at(before)
            .unwrap()
            .is_empty()
    );
    let queue = world.queue();
    let last = queue.last().unwrap();
    assert_eq!(last.1, "failed");
    assert_eq!(last.2.as_deref(), reply["errorCode"].as_str());
}

fn socket_env(name: &str, path: &Path) -> (String, String) {
    (name.to_owned(), path.display().to_string())
}

fn wait_for(path: &Path, what: &str) {
    trellis::testing::wait_until(what, || path.exists());
}

fn edit_rust(world: &World, text: &str) {
    fs::write(world.checkout.root.join("rust/u00000.rs"), text).unwrap();
}

/// Changes only the file's modification time, which publishes a new pin of the same revision.
fn touch_rust(world: &World) {
    let file = fs::File::options()
        .write(true)
        .open(world.checkout.root.join("rust/u00000.rs"))
        .unwrap();
    file.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(60))
        .unwrap();
}

/// Runs a pickup whose import pauses while staged; `at_pause` edits the workspace and may
/// release further pauses. Returns the reply once the pickup has finished.
fn stale_pickup(world: &World, staging: &Path, at_stage: impl FnOnce(&World)) -> (Output, Value) {
    let artifact = world.java_artifact(None);
    let child = world
        .pickup_command(&artifact)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    wait_for(&staging.with_extension("ready"), "the import to stage");
    at_stage(world);
    drop(UnixStream::connect(staging).unwrap());
    let output = child.wait_with_output().unwrap();
    let reply = serde_json::from_slice(&output.stdout).unwrap_or(Value::Null);
    (output, reply)
}

fn assert_stale(world: &World, output: &Output, reply: &Value, advanced: IndexPin) {
    assert!(!output.status.success());
    assert_eq!(reply["state"], "failed", "{reply}");
    assert_eq!(reply["errorCode"], "stale_basis: head revision changed");
    assert_eq!(world.batches(), 0, "a late batch published nothing");
    let queue = world.queue();
    assert_eq!(
        queue.last().unwrap().2.as_deref(),
        Some("stale_basis: head revision changed")
    );
    // The drain published the edit natively; only the batch was refused.
    trellis::testing::wait_until("the edit published natively", || {
        world.head().index_revision > advanced.index_revision
    });
    assert!(
        world
            .store
            .selected_raw_inputs_at(world.head())
            .unwrap()
            .is_empty()
    );
}

#[test]
fn generated_import_rejected_when_head_moved() {
    let sockets = Builder::new()
        .prefix("generated-stale-")
        .tempdir_in("/tmp")
        .unwrap();
    let staging = sockets.path().join("stage.sock");
    let world = world(&[socket_env("TRELLIS_TEST_SEMANTIC_STAGING_SOCKET", &staging)]);
    let advanced = world.head();
    let (output, reply) = stale_pickup(&world, &staging, |world| {
        edit_rust(world, "fn u00000() { moved(); }\n");
    });
    assert_stale(&world, &output, &reply, advanced);
}

/// Runs a pickup whose import pauses after its first join, before the watcher drain that
/// precedes the cutoff; `at_pause` changes the workspace there. The import ends without
/// joining a head whose native revision differs from the captured one: that join would pause
/// at the second socket, which fails the test.
fn pickup_paused_after_join(at_pause: impl FnOnce(&World)) -> (World, IndexPin, Output, Value) {
    let sockets = Builder::new()
        .prefix("generated-joined-")
        .tempdir_in("/tmp")
        .unwrap();
    let joined = sockets.path().join("joined.sock");
    let moved = sockets.path().join("moved.sock");
    let world = world(&[
        socket_env("TRELLIS_TEST_SEMANTIC_JOINED_SOCKET", &joined),
        socket_env("TRELLIS_TEST_SEMANTIC_CUTOFF_SOCKET", &moved),
    ]);
    let before = world.head();
    let artifact = world.java_artifact(None);
    let mut child = world
        .pickup_command(&artifact)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    wait_for(&joined.with_extension("ready"), "the first join");
    at_pause(&world);
    drop(UnixStream::connect(&joined).unwrap());
    let moved = moved.with_extension("ready");
    trellis::testing::wait_until("the import to end", || {
        moved.exists() || child.try_wait().unwrap().is_some()
    });
    if moved.exists() {
        child.kill().unwrap();
        child.wait().unwrap();
        panic!("the import joined a head with another native revision");
    }
    let output = child.wait_with_output().unwrap();
    let reply = serde_json::from_slice(&output.stdout).unwrap_or(Value::Null);
    (world, before, output, reply)
}

/// How often the import of the last request was claimed and its result read, from the daemon's
/// diagnostics, once that request has ended.
fn claims_and_reads(world: &World) -> (usize, usize) {
    let id = world.queue().last().unwrap().0.clone();
    let mut log = String::new();
    trellis::testing::wait_until("the request's last marker", || {
        log = fs::read_to_string(world.checkout.daemon_stderr()).unwrap_or_default();
        log.contains(&format!("request_terminal detail=id={id}"))
    });
    (
        log.matches(&format!("request_claimed detail=id={id}"))
            .count(),
        log.matches("scope=request phase=stage_batch").count(),
    )
}

/// An edit while the import takes in an earlier one neither sends its request back to the queue
/// nor has the result read again (#2176).
#[test]
fn generated_import_is_read_once_when_an_edit_interrupts_the_drain() {
    let sockets = Builder::new()
        .prefix("generated-drift-")
        .tempdir_in("/tmp")
        .unwrap();
    let joined = sockets.path().join("joined.sock");
    let verify = sockets.path().join("verify.sock");
    let world = world(&[
        socket_env("TRELLIS_TEST_SEMANTIC_JOINED_SOCKET", &joined),
        socket_env("TRELLIS_TEST_NATIVE_VERIFY_SOCKET", &verify),
        ("TRELLIS_INDEX_DIAGNOSTICS".to_owned(), "1".to_owned()),
    ]);
    let before = world.head();
    let artifact = world.java_artifact(None);
    let child = world
        .pickup_command(&artifact)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    wait_for(&joined.with_extension("ready"), "the join");
    edit_rust(&world, "fn u00000() { moved(); }\n");
    drop(UnixStream::connect(&joined).unwrap());
    // The first edit is being published. Its capture no longer matches after the second.
    wait_for(&verify.with_extension("ready"), "the edit's publication");
    edit_rust(&world, "fn u00000() { moved_again(); }\n");
    drop(UnixStream::connect(&verify).unwrap());
    let output = child.wait_with_output().unwrap();
    let reply = serde_json::from_slice(&output.stdout).unwrap_or(Value::Null);
    assert_stale(&world, &output, &reply, before);
    assert_eq!(claims_and_reads(&world), (1, 1));
}

/// The lookup steps that each join's budget had spent at its start and at its end, from the
/// daemon's diagnostics.
fn join_steps(world: &World) -> Vec<(u64, u64)> {
    fs::read_to_string(world.checkout.daemon_stderr())
        .unwrap()
        .lines()
        .filter_map(|line| line.strip_prefix("semantic-join-ledger "))
        .map(|ledger| {
            let ledger: Value = serde_json::from_str(ledger).unwrap();
            // The first pass looks nothing up.
            let first = &ledger["passes"][0];
            assert_eq!(first["pass"], "native");
            (
                first["lookupSteps"].as_u64().unwrap(),
                ledger["lookupSteps"].as_u64().unwrap(),
            )
        })
        .collect()
}

/// An edit after the join neither sends the request back to the queue nor has the result read
/// again. The result is joined again, with a new lookup budget (#2176).
#[test]
fn generated_import_interrupted_after_its_join_is_joined_again_with_a_new_budget() {
    let joined = "TRELLIS_TEST_SEMANTIC_JOINED_SOCKET";
    // Where the import pauses, whether the file is touched then, and the change accepted later.
    let cases = [
        // The capture check finds the touched file.
        ("TRELLIS_TEST_SEMANTIC_CAPTURE_SOCKET", true, None),
        // The drain publishes the touched file at a new pin.
        (joined, true, None),
        // It does too, but another change overtakes it.
        (joined, true, Some("once published rust/u00000.rs")),
        // The last check before the publication finds the change.
        (joined, false, Some("once checked rust/u00000.rs")),
    ];
    for (pause, touched, accepted) in cases {
        let sockets = Builder::new()
            .prefix("generated-again-")
            .tempdir_in("/tmp")
            .unwrap();
        let socket = sockets.path().join("pause.sock");
        let edits = sockets.path().join("accepted");
        let world = world(&[
            socket_env(pause, &socket),
            socket_env("TRELLIS_TEST_SEMANTIC_ACCEPTED_EDITS", &edits),
            ("TRELLIS_INDEX_DIAGNOSTICS".to_owned(), "1".to_owned()),
        ]);
        let before = world.head();
        let artifact = world.java_artifact(None);
        let child = world
            .pickup_command(&artifact)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        wait_for(&socket.with_extension("ready"), "the import to pause");
        if touched {
            touch_rust(&world);
        }
        if let Some(accepted) = accepted {
            fs::write(&edits, accepted).unwrap();
        }
        drop(UnixStream::connect(&socket).unwrap());
        let output = child.wait_with_output().unwrap();
        crate::child::assert_cli_success(&output, format_args!("{pause} {accepted:?}"));
        assert!(!edits.exists(), "the change was accepted");
        assert_eq!(claims_and_reads(&world), (1, 1), "{pause} {accepted:?}");
        let steps = join_steps(&world);
        assert!(
            steps.len() == 2 && steps.iter().all(|(start, end)| *start == 0 && *end > 0),
            "{pause} {accepted:?}: {steps:?}"
        );
        let head = world.head();
        // A touched file is published at a pin of its own, before the batch.
        assert!(head.index_revision > before.index_revision + u64::from(touched));
        assert_eq!(
            native_revision(&world, head),
            native_revision(&world, before)
        );
        assert!(complete_documents(&world.store, head, "scip-java") > 0);
    }
}

/// An edit during the reading of an external import is published before the join, so the import
/// is joined only once, at the new head (#2176).
#[test]
fn external_import_takes_in_waiting_edits_before_it_is_joined() {
    let sockets = Builder::new()
        .prefix("external-read-")
        .tempdir_in("/tmp")
        .unwrap();
    let staging = sockets.path().join("stage.sock");
    let accepted = sockets.path().join("accepted");
    fs::write(&accepted, "staged rust/u00000.rs").unwrap();
    let world = world(&[
        socket_env("TRELLIS_TEST_SEMANTIC_STAGING_SOCKET", &staging),
        ("TRELLIS_INDEX_DIAGNOSTICS".to_owned(), "1".to_owned()),
        socket_env("TRELLIS_TEST_SEMANTIC_ACCEPTED_EDITS", &accepted),
    ]);
    let (descriptor, sha) = external_batch(&world);
    let before = native_revision(&world, world.head());
    let output = std::thread::scope(|scope| {
        let import = scope.spawn(|| import(&world, &descriptor, &sha));
        wait_for(&staging.with_extension("ready"), "the import to stage");
        edit_rust(&world, "fn u00000() { moved(); }\n");
        drop(UnixStream::connect(&staging).unwrap());
        import.join().unwrap()
    });
    crate::child::assert_cli_success(&output, "the import");
    assert_ne!(native_revision(&world, world.head()), before);
    assert_eq!(claims_and_reads(&world), (1, 1));
    assert_eq!(join_steps(&world).len(), 1);
}

/// Runs a pickup that is claimed only after an edit made the head outdated for it: an external
/// import ahead of it in the queue publishes the edit. `at_claim` runs while the pickup is
/// claimed but not started, with the edited file's old text; `released` once it goes on.
fn pickup_behind_an_edit(
    env: &[(String, String)],
    at_claim: impl FnOnce(&World, &str),
    released: impl FnOnce(&World),
) -> (World, Output, Value) {
    let sockets = Builder::new()
        .prefix("generated-behind-")
        .tempdir_in("/tmp")
        .unwrap();
    let claim = sockets.path().join("claim.sock");
    let mut all = vec![
        socket_env("TRELLIS_TEST_SEMANTIC_CRASH_AFTER_CLAIM_SOCKET", &claim),
        ("TRELLIS_INDEX_DIAGNOSTICS".to_owned(), "1".to_owned()),
    ];
    all.extend_from_slice(env);
    let world = world(&all);
    let original = fs::read_to_string(world.checkout.root.join("rust/u00000.rs")).unwrap();
    let (descriptor, sha) = external_batch(&world);
    let artifact = world.java_artifact(None);
    let rows = world.queue().len();
    let pickup = std::thread::scope(|scope| {
        let ahead = scope.spawn(|| import(&world, &descriptor, &sha));
        wait_for(&claim, "the external import's claim");
        let pickup = world
            .pickup_command(&artifact)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        trellis::testing::wait_until("the pickup's request", || world.queue().len() == rows + 2);
        edit_rust(&world, "fn u00000() { moved(); }\n");
        // The pickup's claim then pauses at a socket of its own.
        let first = claim.with_extension("first");
        fs::rename(&claim, &first).unwrap();
        drop(UnixStream::connect(&first).unwrap());
        crate::child::assert_cli_success(&ahead.join().unwrap(), "the import ahead");
        pickup
    });
    wait_for(&claim, "the pickup's claim");
    at_claim(&world, &original);
    fs::write(claim.with_extension("done"), []).unwrap();
    drop(UnixStream::connect(&claim).unwrap());
    released(&world);
    let output = pickup.wait_with_output().unwrap();
    let reply = serde_json::from_slice(&output.stdout).unwrap_or(Value::Null);
    (world, output, reply)
}

/// An import whose basis is gone when it starts ends without being read (#2176). Only its
/// descriptor is checked before that.
#[test]
fn generated_import_outdated_at_its_start_is_not_read() {
    /// Overwrites the files of the pickup's batch that `select` picks by name.
    fn damage(world: &World, select: fn(&str) -> bool) {
        let mut dirs = vec![cache_dir(&world.checkout.home).join("producers")];
        let mut damaged = 0;
        while let Some(dir) = dirs.pop() {
            for entry in fs::read_dir(dir).unwrap().map(Result::unwrap) {
                let name = entry.file_name().into_string().unwrap();
                if entry.file_type().unwrap().is_dir() {
                    dirs.push(entry.path());
                } else if entry
                    .path()
                    .components()
                    .any(|part| part.as_os_str() == "batch")
                    && select(&name)
                {
                    fs::write(entry.path(), "damaged").unwrap();
                    damaged += 1;
                }
            }
        }
        assert!(damaged > 0);
    }
    type AtClaim = fn(&World, &str);
    let cases: [(AtClaim, &str); 3] = [
        (|_, _| {}, "stale_basis"),
        (
            |world, _| damage(world, |name| name != "descriptor.json"),
            "stale_basis",
        ),
        (
            |world, _| damage(world, |name| name == "descriptor.json"),
            "invalid_request",
        ),
    ];
    for (at_claim, code) in cases {
        let (world, output, reply) = pickup_behind_an_edit(&[], at_claim, |_| {});
        assert!(!output.status.success());
        let error = reply["errorCode"].as_str().unwrap();
        assert_eq!(error.split(':').next(), Some(code), "{error}");
        assert_eq!(
            claims_and_reads(&world),
            (1, 1),
            "only the import ahead was read"
        );
        assert_eq!(world.batches(), 1);
    }
}

/// An undone edit that waits when an outdated import starts brings its basis back (#2092).
#[test]
fn generated_import_takes_in_an_undone_edit_before_it_is_read() {
    let (world, output, reply) = pickup_behind_an_edit(&[], edit_rust, |_| {});
    crate::child::assert_cli_success(&output, format_args!("{reply}"));
    assert_eq!(claims_and_reads(&world), (1, 2));
    // The evidence of the import ahead follows the edits on its own.
    let head = trellis::testing::wait_until_caught_up(&world.store);
    assert!(complete_documents(&world.store, head, "scip-java") > 0);
}

/// Edits that keep interrupting the drain can't decide that the basis is gone: the request goes
/// back to the queue under the same writer, until the undone edit is taken in (#2176).
#[test]
fn generated_import_waits_in_the_queue_while_no_drain_finishes() {
    let hooks = tempfile::tempdir().unwrap();
    let unfinished = hooks.path().join("unfinished");
    let incarnations = |world: &World| -> Vec<Option<String>> {
        let db = rusqlite::Connection::open_with_flags(
            world.store.request_db_path(),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let mut rows = db
            .prepare("SELECT claim_incarnation FROM requests ORDER BY seq DESC LIMIT 2")
            .unwrap();
        rows.query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    };
    let (world, output, reply) = pickup_behind_an_edit(
        &[socket_env(
            "TRELLIS_TEST_SEMANTIC_ACCEPTED_EDITS",
            &unfinished,
        )],
        |world, original| {
            edit_rust(world, original);
            fs::write(&unfinished, "unpublished rust/u00000.rs").unwrap();
        },
        |world| {
            let id = world.queue().last().unwrap().0.clone();
            let claims = || {
                fs::read_to_string(world.checkout.daemon_stderr())
                    .unwrap_or_default()
                    .matches(&format!("request_claimed detail=id={id}"))
                    .count()
            };
            // First no drain publishes, then each one does and is overtaken by another edit.
            for stage in ["unpublished", "published"] {
                // Renamed into place, so a drain never sees it empty.
                let next = unfinished.with_extension("next");
                fs::write(&next, format!("{stage} rust/u00000.rs")).unwrap();
                fs::rename(&next, &unfinished).unwrap();
                let before = claims();
                trellis::testing::wait_until("the request to be claimed again", || {
                    claims() >= before + 2
                });
                assert_ne!(world.queue().last().unwrap().1, "failed");
            }
            let log = fs::read_to_string(world.checkout.daemon_stderr()).unwrap();
            assert_eq!(
                log.matches("scope=request phase=stage_batch").count(),
                1,
                "only the import ahead was read"
            );
            fs::remove_file(&unfinished).unwrap();
        },
    );
    crate::child::assert_cli_success(&output, format_args!("{reply}"));
    // The evidence of the import ahead follows the edits on its own.
    let head = trellis::testing::wait_until_caught_up(&world.store);
    assert!(complete_documents(&world.store, head, "scip-java") > 0);
    let rows = incarnations(&world);
    assert!(rows[0].is_some() && rows[0] == rows[1], "{rows:?}");
}

/// An edit during the reading is published before the join, which then doesn't start (#2176).
#[test]
fn generated_import_edited_while_read_is_not_joined() {
    let sockets = Builder::new()
        .prefix("generated-read-")
        .tempdir_in("/tmp")
        .unwrap();
    let staging = sockets.path().join("stage.sock");
    let joined = sockets.path().join("joined.sock");
    let accepted = sockets.path().join("accepted");
    fs::write(&accepted, "staged rust/u00000.rs").unwrap();
    let world = world(&[
        socket_env("TRELLIS_TEST_SEMANTIC_STAGING_SOCKET", &staging),
        socket_env("TRELLIS_TEST_SEMANTIC_JOINED_SOCKET", &joined),
        ("TRELLIS_INDEX_DIAGNOSTICS".to_owned(), "1".to_owned()),
        socket_env("TRELLIS_TEST_SEMANTIC_ACCEPTED_EDITS", &accepted),
    ]);
    let before = world.head();
    let (output, reply) = stale_pickup(&world, &staging, |world| {
        edit_rust(world, "fn u00000() { moved(); }\n");
    });
    assert!(!joined.exists(), "the import was joined");
    assert_stale(&world, &output, &reply, before);
    assert_eq!(claims_and_reads(&world), (1, 1));
}

fn native_revision(world: &World, pin: IndexPin) -> String {
    world
        .store
        .retained_native_snapshot_at(pin)
        .unwrap()
        .0
        .revision
        .id
}

/// A head that moves after the join and before publication publishes nothing, and the import
/// ends without joining the moved head (#2092).
#[test]
fn generated_import_rejected_when_head_moves_at_cutoff() {
    let (world, before, output, reply) = pickup_paused_after_join(|world| {
        edit_rust(world, "fn u00000() { moved(); }\n");
    });
    assert_stale(&world, &output, &reply, before);
}

/// Only the native revision binds a generated batch: a head that moves to a new pin of the
/// same revision is joined again and the batch publishes (#2092).
#[test]
fn generated_import_follows_a_new_pin_of_the_same_revision() {
    let (world, before, output, reply) = pickup_paused_after_join(touch_rust);
    crate::child::assert_cli_success(&output, format_args!("{reply}"));
    let head = world.head();
    assert!(
        head.index_revision >= before.index_revision + 2,
        "the new pin was published before the batch: {before:?} {head:?}"
    );
    assert_eq!(
        native_revision(&world, head),
        native_revision(&world, before)
    );
    assert_eq!(world.batches(), 1);
    assert!(complete_documents(&world.store, head, "scip-java") > 0);
}

#[test]
fn pickup_batch_with_trailing_slash_survives_full_reuse() {
    // The watcher publishes the edit below: real OS delivery.
    let world = world(&[native_watcher()]);
    let root_uri = file_uri(&world.checkout.root);
    // scip-java always takes the FULL path on reuse.
    let artifact = world.java_artifact(Some(format!("{root_uri}/")));
    let (output, reply) = world.pickup(&artifact);
    crate::child::assert_cli_success(&output, format_args!("{reply}"));
    let imported = world.head();
    assert_eq!(
        world.store.selected_raw_inputs_at(imported).unwrap().len(),
        1
    );
    let documents = complete_documents(&world.store, imported, "scip-java");
    assert!(documents > 0);

    edit_rust(&world, "fn u00000() { unrelated(); }\n");
    trellis::testing::wait_until("the watcher to publish the edit", || {
        world.head().index_revision > imported.index_revision
    });
    // The watcher generation completes at native N; its semantic S follows.
    let head = trellis::testing::wait_until_caught_up(&world.store);
    assert_eq!(
        world.store.selected_raw_inputs_at(head).unwrap().len(),
        1,
        "the batch was dropped when the head moved"
    );
    assert_eq!(
        complete_documents(&world.store, head, "scip-java"),
        documents,
        "reuse failed to re-authenticate the pickup batch"
    );
    let retained = &world.store.selected_raw_inputs_at(head).unwrap()[0];
    assert_eq!(
        retained.descriptor.metadata.project_root,
        format!("{root_uri}/")
    );
    assert_eq!(
        retained.descriptor.generation.as_ref().unwrap().origin,
        GenerationOrigin::OwnerPickup
    );
}

/// A Rust (rust-analyzer) pickup batch is retained and re-authenticated when an unrelated
/// publication moves the head and the store reuses the stored batch.
#[test]
fn rust_pickup_batch_survives_store_reuse() {
    // The watcher publishes the edit below: real OS delivery.
    let world = world(&[native_watcher()]);
    let root_uri = file_uri(&world.checkout.root);
    let artifact = world.reference_artifact("rust-analyzer", "rust", Some(format!("{root_uri}/")));
    let output = world
        .pickup_command_for("rust-analyzer", &artifact)
        .output()
        .unwrap();
    crate::child::assert_cli_success_with(
        &output,
        "rust-analyzer pickup",
        Some(&world.checkout.daemon_stderr()),
    );
    let imported = world.head();
    assert_eq!(
        world.store.selected_raw_inputs_at(imported).unwrap().len(),
        1
    );
    let documents = complete_documents(&world.store, imported, "rust-analyzer");
    assert!(documents > 0);

    fs::write(
        world.checkout.root.join("java/u00000.java"),
        "class u00000 { void unrelated() {} }\n",
    )
    .unwrap();
    trellis::testing::wait_until("the watcher to publish the edit", || {
        world.head().index_revision > imported.index_revision
    });
    // The watcher generation completes at native N; its semantic S follows.
    let head = trellis::testing::wait_until_caught_up(&world.store);
    let retained = world.store.selected_raw_inputs_at(head).unwrap();
    assert_eq!(retained.len(), 1, "the Rust batch was dropped on reuse");
    assert_eq!(
        complete_documents(&world.store, head, "rust-analyzer"),
        documents,
        "reuse failed to re-authenticate the Rust pickup batch"
    );
    assert_eq!(
        retained[0].descriptor.generation.as_ref().unwrap().origin,
        GenerationOrigin::OwnerPickup
    );
}

/// One scip-typescript run covers JavaScript and TypeScript (Decision 0020): the sources are
/// `src/a.ts`, `src/b.tsx` and `src/c.js`.
fn typescript_workspace(root: &Path) {
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("src/a.ts"),
        "export function a(): number { return 1; }\n",
    )
    .unwrap();
    fs::write(
        root.join("src/b.tsx"),
        "export function b(): number { return 2; }\n",
    )
    .unwrap();
    fs::write(root.join("src/c.js"), "export function c() { return 3; }\n").unwrap();
    fs::write(root.join(".gitignore"), ".trellis-semantic-batch*/\n").unwrap();
}

/// A synthetic scip-typescript `Index` over the three sources whose documents carry an empty
/// `language`, as the real producer's do. `edit` may change it before it is written.
fn typescript_artifact(world: &World, edit: impl FnOnce(&mut scip::types::Index)) -> PathBuf {
    let fixture = BatchFixture::from_published(&world.index_db, &world.checkout.root)
        .reference("scip-typescript");
    let docs = ["src/a.ts", "src/b.tsx", "src/c.js"]
        .into_iter()
        .map(DocSpec::new)
        .collect::<Vec<_>>();
    let bytes = edit_scip(&fixture.scip_bytes("", &docs), edit);
    let path = world.checkout.temp.path().join("typescript.scip");
    fs::write(&path, bytes).unwrap();
    path
}

#[test]
fn typescript_pickup_binds_empty_document_language_per_source() {
    let world = world_in(typescript_workspace, &[]);
    let artifact = typescript_artifact(&world, |_| {});
    let output = world
        .pickup_command_for("scip-typescript", &artifact)
        .output()
        .unwrap();
    crate::child::assert_cli_success_with(
        &output,
        "scip-typescript pickup",
        Some(&world.checkout.daemon_stderr()),
    );
    let head = world.head();
    let snapshot = world.store.semantic_at(head).unwrap();
    let mut covered: Vec<_> = snapshot
        .coverage
        .iter()
        .filter(|row| row.producer_id == "scip-typescript")
        .map(|row| {
            assert!(
                row.selected && row.state == trellis::semantic_evidence::CoverageState::Complete,
                "{row:?}"
            );
            (row.language, row.document_path.clone())
        })
        .collect();
    covered.sort();
    use trellis::semantic_evidence::Language::{Javascript, Typescript};
    assert_eq!(
        covered,
        [
            (Javascript, "src/c.js".to_owned()),
            (Typescript, "src/a.ts".to_owned()),
            (Typescript, "src/b.tsx".to_owned()),
        ]
    );
    let typescript: Vec<_> = snapshot
        .provenance
        .iter()
        .filter(|row| row.document.language == "typescript")
        .collect();
    assert!(!typescript.is_empty(), "no typescript provenance");
    for row in typescript {
        assert_eq!(row.producer_id, "scip-typescript");
        assert_eq!(row.freshness, trellis::semantic_evidence::Freshness::Fresh);
        if let Some(basis) = &row.basis {
            assert_eq!(basis.language, Typescript);
        }
    }
    let (languages, claim_languages): (String, Vec<String>) = world
        .store
        .with_index_read_for_tests(|db| {
            let languages =
                db.query_row("SELECT languages FROM semantic_raw_captures", [], |r| {
                    r.get(0)
                })?;
            let claims = db
                .prepare("SELECT DISTINCT d.language FROM semantic_raw_proofs p JOIN semantic_raw_proof_documents d ON d.document_id=p.document_id ORDER BY d.language")?
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<String>>>()?;
            Ok((languages, claims))
        })
        .unwrap();
    assert_eq!(languages, r#"["javascript","typescript"]"#);
    assert_eq!(claim_languages, ["javascript", "typescript"]);
}

#[test]
fn typescript_document_language_must_be_empty_or_exactly_typescript() {
    let world = world_in(typescript_workspace, &[]);
    let before = world.head();
    for language in ["TypeScript", "javascript"] {
        let artifact = typescript_artifact(&world, |index| {
            let document = index
                .documents
                .iter_mut()
                .find(|d| d.relative_path == "src/a.ts")
                .unwrap();
            document.language = language.into();
        });
        let output = world
            .pickup_command_for("scip-typescript", &artifact)
            .output()
            .unwrap();
        let reply: Value = serde_json::from_slice(&output.stdout).unwrap_or(Value::Null);
        assert!(!output.status.success(), "{language} was accepted");
        assert_eq!(reply["state"], "failed", "{reply}");
        let code = reply["errorCode"].as_str().unwrap();
        assert!(
            code.starts_with("invalid_artifact") && code.contains("document source binding"),
            "{language}: {reply}"
        );
    }
    assert_eq!(world.head(), before, "the head did not move");
    assert_eq!(world.batches(), 0);
}

fn sha256(bytes: &[u8]) -> String {
    use sha2::Digest;
    hex::encode(sha2::Sha256::digest(bytes))
}

/// The texts a fixture's driver echoed: each document's hash as `echoed` gives it (the captured
/// text's unless it changes it), and the checkout's text.
struct Echoed<'a> {
    root: &'a Path,
    echoed: &'a dyn Fn(&str, String) -> String,
}

impl trellis::expansions::Documents for Echoed<'_> {
    fn hash(&mut self, path: &str) -> anyhow::Result<Option<String>> {
        Ok(Some((self.echoed)(
            path,
            sha256(&fs::read(self.root.join(path))?),
        )))
    }
    fn text(&mut self, path: &str) -> anyhow::Result<Vec<u8>> {
        Ok(fs::read(self.root.join(path))?)
    }
}

/// A resident rust-analyzer use's handoff for the artifact in `dir`: a driver sidecar with one
/// record-free entry per document at the text the driver echoed, which `echoed` gives (the
/// captured text's hash unless it changes it), validated as the run validates it before it
/// accepts the use (#1690 B2, point 1).
fn validated_handoff(
    root: &Path,
    dir: &Path,
    echoed: &dyn Fn(&str, String) -> String,
) -> Option<ValidatedSidecar> {
    let artifact = fs::read(dir.join(batch::ARTIFACT_PATH)).unwrap();
    let documents: Vec<Value> = trellis::expansions::artifact_documents(&artifact)
        .unwrap()
        .into_iter()
        .map(|(path, _)| {
            let sha = echoed(&path, sha256(&fs::read(root.join(&path)).unwrap()));
            json!({"path": path, "sha256": sha, "status": "complete", "triggers": [],
                "uses": [], "generated": [], "members": []})
        })
        .collect();
    let sidecar = serde_json::to_vec(&json!({"v": 1, "documents": documents})).unwrap();
    let mut budget = trellis::expansions::Budget::of(&BatchLimits::PRODUCTION);
    let validated = trellis::expansions::validate_driver(
        &artifact,
        sidecar,
        &mut Echoed { root, echoed },
        &mut budget,
    );
    Some(validated.unwrap_or_else(|failure| panic!("the handoff validates: {failure}")))
}

fn rust_row() -> profiles::Row {
    profiles::row(
        Target::Real(trellis::producer::ProducerName::RustAnalyzer),
        TrustProfile::Trusted,
    )
    .unwrap()
}

/// A resident run's sidecar is paired with the batch's artifact (#1690 B1), validated again in
/// staged admission, and kept by the capture beside its SCIP bytes, with its hash.
#[test]
fn a_resident_runs_expansion_sidecar_is_admitted_and_stored_with_its_capture() {
    let world = inproc();
    let (dir, descriptor, sha) = world
        .write_run_with(
            rust_row(),
            &["rust"],
            RUN_ID,
            |worktree| world.rust_artifact(worktree, "1.99.1 (58cf8f9c 2026-10-13)"),
            |dir| validated_handoff(&world.root, dir, &|_, sha| sha),
        )
        .unwrap();
    let written = Inproc::descriptor(&descriptor);
    let extension = written.extensions.as_ref().unwrap()[0].clone();
    assert_eq!(extension.relative_path, batch::SNAPSHOT_EXPANSIONS_PATH);
    let sidecar: Value =
        serde_json::from_slice(&fs::read(dir.join(&extension.relative_path)).unwrap()).unwrap();
    for entry in sidecar["documents"].as_array().unwrap() {
        assert_eq!(entry["source"], "resident", "{entry}");
    }
    world.publish_run(RUN_ID, &dir, &descriptor, &sha);
    let db = rusqlite::Connection::open(world.index_db()).unwrap();
    let (stored, bytes): (String, Vec<u8>) = db
        .query_row(
            "SELECT expansions_sha256,expansions_bytes FROM semantic_raw_captures \
             WHERE producer_id='rust-analyzer'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(stored, extension.sha256);
    assert_eq!(sha256(&bytes), extension.sha256);
}

/// #2093: a sidecar's check looks claims up by digest, so a batch with one has its stage's
/// indexes from the start. The same batch without one builds them after its rows.
#[test]
fn a_batch_with_a_sidecar_keeps_its_stage_indexes_from_the_start() {
    for with_sidecar in [false, true] {
        let world = inproc();
        let (dir, descriptor, sha) = world
            .write_run_with(
                rust_row(),
                &["rust"],
                RUN_ID,
                |worktree| world.rust_artifact(worktree, "1.99.1 (58cf8f9c 2026-10-13)"),
                |dir| {
                    with_sidecar
                        .then(|| validated_handoff(&world.root, dir, &|_, sha| sha))
                        .flatten()
                },
            )
            .unwrap();
        let input =
            StageInput::generated(&world.root, GenerationOrigin::TrellisRun, RUN_ID, &dir).unwrap();
        let built = trellis::semantic_batch::testing::late_stage_indexes();
        world.stage(&input, &descriptor, &sha).unwrap();
        assert_eq!(
            trellis::semantic_batch::testing::late_stage_indexes() - built,
            u64::from(!with_sidecar)
        );
    }
}

/// The authoritative check in staged admission (#1690 B2, point 2): a sidecar that does not
/// describe the captured texts fails the import as a typed producer-output failure.
#[test]
fn a_sidecar_for_other_texts_fails_staged_admission() {
    let world = inproc();
    let (dir, descriptor, sha) = world
        .write_run_with(
            rust_row(),
            &["rust"],
            RUN_ID,
            |worktree| world.rust_artifact(worktree, "1.99.1 (58cf8f9c 2026-10-13)"),
            // The driver analysed, and echoed, a text that is not the captured revision's: its
            // sidecar passes the run's check against the echo, and staged admission, which
            // reads the captured texts, refuses it.
            |dir| validated_handoff(&world.root, dir, &|_, _| "0".repeat(64)),
        )
        .unwrap();
    let input =
        StageInput::generated(&world.root, GenerationOrigin::TrellisRun, RUN_ID, &dir).unwrap();
    let error = world.stage(&input, &descriptor, &sha).err().unwrap();
    assert!(
        format!("{error:#}").contains("expansions: document hash"),
        "{error:#}"
    );
}

/// Without a part that has a sidecar, a batch is a phase-1 batch: no sidecar is written and
/// the descriptor names no `extensions`. Only a validated handoff makes a part resident: a
/// sidecar file in the run directory, as a batch command could leave one, is not one (B1a).
#[test]
fn a_batch_without_a_resident_handoff_has_no_extensions() {
    let world = inproc();
    let (dir, descriptor, _) = world
        .write_run_with(
            rust_row(),
            &["rust"],
            RUN_ID,
            |worktree| world.rust_artifact(worktree, "1.99.1 (58cf8f9c 2026-10-13)"),
            |dir| {
                // What the batch command left beside its artifact is not a handoff.
                fs::write(dir.join("out/index.rax.json"), br#"{"v":1,"documents":[]}"#).unwrap();
                None
            },
        )
        .unwrap();
    assert_eq!(Inproc::descriptor(&descriptor).extensions, None);
    assert!(!dir.join(batch::SNAPSHOT_EXPANSIONS_PATH).exists());
}

// ---------------------------------------------------------------------------------------
// #1690 slice 4: `useExtension` claims, and the producer calls they prove.
// ---------------------------------------------------------------------------------------

/// `target` is called inside a macro native measurement leaves opaque, inside one it reads,
/// named without a call, and called where the producer says nothing about the expansion.
const MACRO_USES: &str = "macro_rules! pass { ($e:expr) => { $e }; }
pub fn target() -> bool { true }
pub fn caller() {
    pass!(target());
    assert!(target());
    pass!(target);
    pass!(target());
}
";
const TARGET: &str = "rust-analyzer cargo fixture 0.1.0 target().";
const CALLER: &str = "rust-analyzer cargo fixture 0.1.0 caller().";

fn macro_workspace(root: &Path) {
    fs::create_dir_all(root.join("src")).unwrap();
    for (path, text) in [
        (
            "Cargo.toml",
            "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        ),
        ("src/lib.rs", MACRO_USES),
        ("src/other.rs", "pub fn other() {}\n"),
        (".gitignore", ".trellis-semantic-batch*/\n"),
    ] {
        fs::write(root.join(path), text).unwrap();
    }
}

/// One use of `target` on `line`: its SCIP roles, and `call` as the sidecar annotates it.
type MacroUse = (i32, i32, Option<bool>);

/// What the driver says of [`MACRO_USES`].
const DRIVEN: [MacroUse; 4] = [
    (3, 0, Some(true)),
    (4, 0, Some(true)),
    (5, 0, Some(false)),
    (6, 0, None),
];

/// The columns of `text` in line `line` of [`MACRO_USES`].
fn columns(line: i32, text: &str) -> (i32, i32) {
    let start = MACRO_USES
        .lines()
        .nth(line as usize)
        .unwrap()
        .find(text)
        .unwrap() as i32;
    (start, start + text.len() as i32)
}

fn macro_document(uses: &[MacroUse]) -> DocSpec {
    let mut document = DocSpec::new("src/lib.rs");
    for (line, name, symbol) in [(1, "target", TARGET), (2, "caller", CALLER)] {
        let (start, end) = columns(line, name);
        document = document
            .occurrence(&[line, start, end], &[], symbol, 1)
            .symbol(symbol, 17, &[]);
    }
    for (line, roles, _) in uses {
        let (start, end) = columns(*line, "target");
        document = document.occurrence(&[*line, start, end], &[], TARGET, *roles);
    }
    document
}

/// A validated sidecar that annotates `uses` of `src/lib.rs`, whose definitions come first.
fn macro_handoff(root: &Path, dir: &Path, uses: &[MacroUse]) -> Option<ValidatedSidecar> {
    let artifact = fs::read(dir.join(batch::ARTIFACT_PATH)).unwrap();
    let documents: Vec<Value> = trellis::expansions::artifact_documents(&artifact)
        .unwrap()
        .into_iter()
        .map(|(path, _)| {
            let (mut triggers, mut annotated) = (Vec::<Value>::new(), Vec::new());
            for (index, (line, _, call)) in uses.iter().enumerate() {
                let Some(call) = call.filter(|_| path == "src/lib.rs") else {
                    continue;
                };
                let source = MACRO_USES.lines().nth(*line as usize).unwrap();
                let range = json!([line, 4, source.len() - 1]);
                if triggers.last().is_none_or(|last| last["range"] != range) {
                    triggers.push(json!({"kind":"fnLike","range":range,"macro":"pass!",
                        "annotated":null,"expansion":"complete","descended":1,"uses":0,
                        "generated":0,"members":0,"unresolvedLocal":0,"unrepresentedCalls":0}));
                }
                let count = triggers.last_mut().unwrap();
                count["uses"] = json!(count["uses"].as_u64().unwrap() + 1);
                let (start, end) = columns(*line, "target");
                annotated.push(json!({"occurrence":index + 2,"range":[line,start,end],
                    "call":call,"origin":"source","trigger":triggers.len() - 1}));
            }
            json!({"path":path,"sha256":sha256(&fs::read(root.join(&path)).unwrap()),
                "status":"complete","triggers":triggers,"uses":annotated,"generated":[],
                "members":[]})
        })
        .collect();
    validated(root, &artifact, &documents)
}

/// The driver's sidecar of `documents`, through the pre-acceptance validator.
fn validated(root: &Path, artifact: &[u8], documents: &[Value]) -> Option<ValidatedSidecar> {
    let mut budget = trellis::expansions::Budget::of(&BatchLimits::PRODUCTION);
    let validated = trellis::expansions::validate_driver(
        artifact,
        serde_json::to_vec(&json!({"v":1,"documents":documents})).unwrap(),
        &mut Echoed {
            root,
            echoed: &|_, sha| sha,
        },
        &mut budget,
    );
    Some(validated.unwrap_or_else(|failure| panic!("the handoff validates: {failure}")))
}

impl Inproc {
    /// Publishes a resident rust-analyzer run over `documents`: a full one, or a delta that
    /// re-emits `reemitted`.
    fn publish_macro_run(
        &self,
        id: &str,
        documents: &[DocSpec],
        uses: &[MacroUse],
        reemitted: Option<&[&str]>,
    ) -> IndexPin {
        self.publish_driven_run(id, documents, reemitted, |dir| {
            macro_handoff(&self.root, dir, uses)
        })
    }

    /// As [`Self::publish_macro_run`], with the sidecar `handoff` makes from the run directory.
    fn publish_driven_run(
        &self,
        id: &str,
        documents: &[DocSpec],
        reemitted: Option<&[&str]>,
        handoff: impl FnOnce(&Path) -> Option<ValidatedSidecar>,
    ) -> IndexPin {
        let (dir, descriptor, sha) = self
            .write_run_delta(
                rust_row(),
                &["rust"],
                id,
                |worktree| {
                    let fixture = BatchFixture::from_published(&self.index_db(), &self.root)
                        .reference("rust-analyzer");
                    edit_scip(&fixture.scip_bytes("rust", documents), |index| {
                        let metadata = index.metadata.as_mut().unwrap();
                        metadata.project_root = worktree.into();
                        metadata.tool_info.as_mut().unwrap().version =
                            "1.99.1 (58cf8f9c 2026-10-13)".into();
                    })
                },
                handoff,
                reemitted,
            )
            .unwrap();
        // A delta's run has its base's settings.
        use crate::semantic_delta_import::{SETTINGS, record};
        self.state()
            .write_run_record(&record(id, TrustProfile::Trusted, Some(SETTINGS)))
            .unwrap();
        self.publish_run(id, &dir, &descriptor, &sha)
    }

    fn publish_uses(&self, uses: &[MacroUse]) -> IndexPin {
        let documents = [macro_document(uses), DocSpec::new("src/other.rs")];
        self.publish_macro_run(RUN_ID, &documents, uses, None)
    }

    /// Each published producer use of `target`: its line, its `use`, and its trigger's kind.
    fn uses_at(&self, pin: IndexPin) -> Vec<(usize, String, Option<String>)> {
        let evidence = self
            .store
            .producer_reference_evidence_for_tests(pin, "rust-analyzer")
            .unwrap();
        evidence
            .references
            .iter()
            .map(|row| {
                let value = serde_json::to_value(row).unwrap();
                let line = MACRO_USES[..row.range.start].matches('\n').count();
                assert_eq!(
                    row.expansion.is_some(),
                    row.extension_derived_from.is_some(),
                    "{value}"
                );
                (
                    line,
                    value["use"].as_str().unwrap_or("reference").to_owned(),
                    value["expansion"]["trigger"]["kind"]
                        .as_str()
                        .map(str::to_owned),
                )
            })
            .collect()
    }

    /// The stored tally of producer calls at the head, over its published rows.
    fn stored_producer_calls(&self) -> (i64, i64) {
        rusqlite::Connection::open(self.index_db())
            .unwrap()
            .query_row(
                "SELECT (SELECT sum(producer_calls) FROM semantic_payloads),\
                 (SELECT count(*) FROM semantic_producer_references WHERE is_call=1)",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap()
    }
}

fn row(line: usize, kind: &str, trigger: Option<&str>) -> (usize, String, Option<String>) {
    (line, kind.to_owned(), trigger.map(str::to_owned))
}

/// C1: a use the producer calls is a producer call inside a macro native measurement left
/// opaque; the site it measured keeps its exact native join, and a use without `call`, or
/// without an annotation, stays a reference. Nothing native changes.
#[test]
fn an_annotated_call_inside_a_native_gap_is_a_producer_call() {
    let publish = |uses: &[MacroUse]| {
        let world = inproc_in(macro_workspace, |_| {});
        let pin = world.publish_uses(uses);
        (world, pin)
    };
    let (world, pin) = publish(&DRIVEN);
    assert_eq!(
        world.uses_at(pin),
        [
            row(3, "call", Some("macroInvocation")),
            row(5, "reference", Some("macroInvocation")),
            row(6, "reference", None),
        ]
    );
    assert_eq!(world.stored_producer_calls(), (1, 1));

    let (plain, plain_pin) = publish(&DRIVEN.map(|(line, roles, _)| (line, roles, None)));
    let native = |world: &Inproc, pin| {
        let rows = world.store.semantic_at(pin).unwrap();
        let bound = rows
            .call_bindings
            .iter()
            .filter(|row| row.call_id.is_some());
        (bound.count(), rows.call_bindings.len(), rows.coverage.len())
    };
    assert_eq!(native(&world, pin), native(&plain, plain_pin));
    assert_eq!(
        native(&world, pin).0,
        1,
        "the call `assert!` holds is native"
    );
    assert_eq!(plain.stored_producer_calls(), (0, 0));
}

/// C1: both native families must have recorded the gap. Without a `callee` gap the use stays a
/// reference; without a `reference` gap #1684 admits nothing.
#[test]
fn a_producer_call_needs_both_native_gaps() {
    use trellis::native_evidence::MeasurementKind;
    for (dropped, expected) in [
        (
            MeasurementKind::Callee,
            vec![row(3, "reference", Some("macroInvocation"))],
        ),
        (MeasurementKind::Reference, vec![]),
    ] {
        let world = inproc_in(macro_workspace, |artifact| {
            for report in &mut artifact.capability_reports {
                for family in &mut report.families {
                    if family.kind == dropped {
                        family.gaps.clear();
                    }
                }
            }
        });
        let pin = world.publish_uses(&DRIVEN[..1]);
        assert_eq!(world.uses_at(pin), expected, "{dropped:?}");
        assert_eq!(world.stored_producer_calls(), (0, 0));
    }
}

/// C3's order: a call proof wins over a reference proof and an annotated one over an
/// unannotated one, whichever claim comes first; identical occurrences share one claim, whose
/// extension is the call.
#[test]
fn a_call_proof_wins_one_rows_evidence() {
    let call = || vec![row(3, "call", Some("macroInvocation"))];
    let reference = || vec![row(3, "reference", Some("macroInvocation"))];
    for (uses, expected) in [
        ([(3, 0, Some(true)), (3, 8, Some(false))], call()),
        ([(3, 0, Some(false)), (3, 8, Some(true))], call()),
        ([(3, 0, None), (3, 8, Some(false))], reference()),
        ([(3, 0, Some(false)), (3, 8, None)], reference()),
        ([(3, 0, Some(false)), (3, 0, Some(true))], call()),
    ] {
        let world = inproc_in(macro_workspace, |_| {});
        let pin = world.publish_uses(&uses);
        assert_eq!(world.uses_at(pin), expected, "{uses:?}");
    }
}

/// Catch-up over a new native revision, witnessed or by a full rejoin that reads the capture's
/// stored sidecar, and a delta that inherits the document, all keep its producer calls.
#[test]
fn producer_calls_survive_catch_up_and_delta_inheritance() {
    let world = inproc_in(macro_workspace, |_| {});
    let pin = world.publish_uses(&DRIVEN);
    let uses = world.uses_at(pin);
    assert_eq!(uses.iter().filter(|row| row.1 == "call").count(), 1);

    let delta = [DocSpec::new("src/other.rs")];
    let pin = world.publish_macro_run(OTHER_ID, &delta, &[], Some(&["src/other.rs"]));
    assert_eq!(world.uses_at(pin), uses, "delta");

    for full in [false, true] {
        world
            .store
            .update_semantic_test_hooks_for_tests(|hooks| hooks.force_full_rejoin = full);
        fs::write(
            world.root.join("unrelated.js"),
            format!("function unrelated() {{ return {full}; }}\n"),
        )
        .unwrap();
        world.republish_with_rejoin();
        let pin = world.store.index_baseline().unwrap();
        assert_eq!(world.uses_at(pin), uses, "full rejoin: {full}");
    }
}

// ---------------------------------------------------------------------------------------
// #1690 slice 5: `generatedUse` claims, the uses no source token names.
// ---------------------------------------------------------------------------------------

/// `helper` is called by a macro's body, by a derive whose helper attribute names it (as serde
/// and clap derives do), and by a macro inside another macro's argument.
const GENERATED_USES: &str = "macro_rules! body { () => { crate::helper() }; }
pub fn helper() -> bool { true }
pub fn caller() {
    body!();
}
#[derive(Caller)]
#[caller(with = \"helper\")]
pub struct Derived;
pub fn nested() {
    pass!(body!());
}
pub fn unread() {
    body!();
}
pub fn holder() {
    #[derive(Caller)]
    struct Inner;
}
";
const HELPER: &str = "rust-analyzer cargo fixture 0.1.0 helper().";

fn generated_workspace(root: &Path) {
    macro_workspace(root);
    fs::write(root.join("src/lib.rs"), GENERATED_USES).unwrap();
}

/// One trigger of [`GENERATED_USES`]: its kind, its line and text, its annotated item's line and
/// name, how many unresolved locals it has, and the `(symbol, call, origin)` it generates.
struct Driven<'a> {
    kind: &'a str,
    at: (i32, &'a str),
    annotated: Option<(i32, &'a str)>,
    unresolved_local: u64,
    generated: &'a [(&'a str, bool, &'a str)],
}

fn generated_span(source: &str, (line, text): (i32, &str)) -> [i32; 3] {
    let source = source.lines().nth(line as usize).unwrap();
    let start = source.find(text).unwrap() as i32;
    [line, start, start + text.len() as i32]
}

fn body(line: i32) -> Driven<'static> {
    Driven {
        kind: "fnLike",
        at: (line, "body!()"),
        annotated: None,
        unresolved_local: 0,
        generated: &[(HELPER, true, "definitionBody")],
    }
}

/// The derive, whose output calls the `helper` its attribute names in a string.
const DERIVE: Driven<'static> = Driven {
    kind: "derive",
    at: (5, "Caller"),
    annotated: Some((7, "Derived")),
    unresolved_local: 0,
    generated: &[(HELPER, true, "generated")],
};

impl Inproc {
    /// Publishes a run whose artifact defines `helper` at each of `definitions`.
    fn publish_generated(&self, driven: &[Driven<'_>], definitions: &[(i32, &str)]) -> IndexPin {
        self.publish_generated_in(GENERATED_USES, driven, definitions)
    }

    /// As [`Self::publish_generated`], when `src/lib.rs` is `source`.
    fn publish_generated_in(
        &self,
        source: &str,
        driven: &[Driven<'_>],
        definitions: &[(i32, &str)],
    ) -> IndexPin {
        let mut document = DocSpec::new("src/lib.rs");
        for at in definitions {
            document = document.occurrence(&generated_span(source, *at), &[], HELPER, 1);
        }
        let documents = [
            document.symbol(HELPER, 17, &[]),
            DocSpec::new("src/other.rs"),
        ];
        self.publish_driven_run(RUN_ID, &documents, None, |dir| {
            let artifact = fs::read(dir.join(batch::ARTIFACT_PATH)).unwrap();
            let entries: Vec<Value> = trellis::expansions::artifact_documents(&artifact)
                .unwrap()
                .into_iter()
                .map(|(path, _)| {
                    let driven = if path == "src/lib.rs" { driven } else { &[] };
                    let triggers: Vec<Value> = driven
                        .iter()
                        .map(|trigger| {
                            json!({"kind":trigger.kind,"range":generated_span(source, trigger.at),
                                "macro":null,"annotated":trigger.annotated.map(|at| generated_span(source, at)),
                                "expansion":"complete","descended":0,"uses":0,
                                "generated":trigger.generated.len(),"members":0,
                                "unresolvedLocal":trigger.unresolved_local,
                                "unrepresentedCalls":0})
                        })
                        .collect();
                    let generated: Vec<Value> = driven
                        .iter()
                        .enumerate()
                        .flat_map(|(at, trigger)| {
                            trigger.generated.iter().map(move |(symbol, call, origin)| {
                                json!({"symbol":symbol,"call":call,"origin":origin,"trigger":at})
                            })
                        })
                        .collect();
                    json!({"path":path,"sha256":sha256(&fs::read(self.root.join(&path)).unwrap()),
                        "status":"complete","triggers":triggers,"uses":[],"generated":generated,
                        "members":[]})
                })
                .collect();
            validated(&self.root, &artifact, &entries)
        })
    }

    /// Each published generated use: the source its range covers, its `use`, its origin and its
    /// owner's syntax ID.
    fn generated_at(&self, pin: IndexPin) -> Vec<(String, String, String, Option<String>)> {
        self.store
            .producer_reference_evidence_for_tests(pin, "rust-analyzer")
            .unwrap()
            .references
            .iter()
            .map(|row| {
                let value = serde_json::to_value(row).unwrap();
                assert_eq!(value["derivedFrom"]["recordKind"], "generatedUse");
                assert_eq!(value["roles"], json!(["read"]));
                assert!(row.extension_derived_from.is_none());
                (
                    GENERATED_USES[row.range.start..row.range.end].to_owned(),
                    value["use"].as_str().unwrap_or("reference").to_owned(),
                    value["expansion"]["origin"].as_str().unwrap().to_owned(),
                    row.owner_syntax_id.clone(),
                )
            })
            .collect()
    }

    /// How many raw `generatedUse` proofs are stored.
    fn generated_proofs(&self) -> i64 {
        rusqlite::Connection::open(self.index_db())
            .unwrap()
            .query_row(
                "SELECT count(*) FROM semantic_raw_proofs WHERE record_kind='generatedUse'",
                [],
                |row| row.get(0),
            )
            .unwrap()
    }

    /// The line each reference region of `src/lib.rs` the head proves starts on.
    fn regions_at(&self, pin: IndexPin) -> Vec<usize> {
        self.store
            .producer_reference_evidence_for_tests(pin, "rust-analyzer")
            .unwrap()
            .regions
            .iter()
            .filter(|region| region.document.path == "src/lib.rs")
            .map(|region| GENERATED_USES[..region.range.start].matches('\n').count())
            .collect()
    }
}

/// A checkout of [`GENERATED_USES`], with the syntax ID of each named declaration in it.
fn generated_world(
    measured: impl FnOnce(&mut trellis::native_evidence::Artifact),
) -> (Inproc, BTreeMap<String, String>) {
    let mut ids = BTreeMap::new();
    let world = inproc_in(generated_workspace, |artifact| {
        for declaration in &artifact.declarations {
            if let Some(name) = &declaration.name {
                ids.insert(name.clone(), declaration.syntax_id.clone());
            }
        }
        measured(artifact);
    });
    (world, ids)
}

/// C3: a call a `macro_rules!` body makes and one a derive makes are producer calls. Their place
/// is the macro's recorded gap; the first's owner is the function around it, the second's the
/// item the derive annotates. Catch-up from the stored capture and a delta keep them.
#[test]
fn a_generated_call_is_a_producer_call_at_its_macro() {
    let (world, ids) = generated_world(|_| {});
    let pin = world.publish_generated(&[body(3), DERIVE], &[(1, "helper")]);
    let rows = world.generated_at(pin);
    assert_eq!(rows.len(), 2, "{rows:?}");
    let (place, kind, origin, owner) = &rows[0];
    assert!(
        place.starts_with("body!") && !place.contains('\n'),
        "{place}"
    );
    assert_eq!((kind.as_str(), origin.as_str()), ("call", "definitionBody"));
    assert_eq!(owner.as_ref(), ids.get("caller"));
    let (place, kind, origin, owner) = &rows[1];
    assert!(place.contains("derive(Caller)"), "{place}");
    assert_eq!((kind.as_str(), origin.as_str()), ("call", "generated"));
    assert_eq!(owner.as_ref(), ids.get("Derived"));
    assert_eq!(world.stored_producer_calls(), (2, 2));

    let delta = [DocSpec::new("src/other.rs")];
    let pin = world.publish_macro_run(OTHER_ID, &delta, &[], Some(&["src/other.rs"]));
    assert_eq!(world.generated_at(pin), rows, "delta");
    for full in [false, true] {
        world
            .store
            .update_semantic_test_hooks_for_tests(|hooks| hooks.force_full_rejoin = full);
        fs::write(
            world.root.join("unrelated.js"),
            format!("function unrelated() {{ return {full}; }}\n"),
        )
        .unwrap();
        world.republish_with_rejoin();
        let pin = world.store.index_baseline().unwrap();
        assert_eq!(world.generated_at(pin), rows, "full rejoin: {full}");
    }
}

/// Joining a generated use searches the document's gaps; it never scans them. A scan for each
/// of these sibling macros would read `SIBLINGS`² / 2 gaps.
#[test]
fn many_generated_uses_join_without_scanning_the_gaps() {
    const SIBLINGS: usize = 1_024;
    let source = format!(
        "macro_rules! body {{ () => {{ crate::helper() }}; }}\npub fn helper() -> bool {{ true }}\n\
         pub fn caller() {{\n{}}}\n",
        "    body!();\n".repeat(SIBLINGS)
    );
    let world = inproc_in(
        |root| {
            macro_workspace(root);
            fs::write(root.join("src/lib.rs"), &source).unwrap();
        },
        |_| {},
    );
    let driven: Vec<_> = (0..SIBLINGS).map(|at| body(3 + at as i32)).collect();
    trellis::semantic_import::take_gap_ranges_read_for_tests();
    world.publish_generated_in(&source, &driven, &[(1, "helper")]);
    let read = trellis::semantic_import::take_gap_ranges_read_for_tests();
    assert_eq!(
        world.stored_producer_calls(),
        (SIBLINGS as i64, SIBLINGS as i64)
    );
    // Each use's few searches, and a few passes over all the gaps for the document.
    let searches = SIBLINGS * 12 * SIBLINGS.ilog2() as usize;
    assert!((SIBLINGS..=searches).contains(&read), "{read} gaps read");
}

/// A derive's owner is the type it annotates, also inside a function. When the annotated item
/// joins no declaration there is no owner; nothing around it stands in.
#[test]
fn a_derives_owner_is_only_its_exact_item() {
    let (world, ids) = generated_world(|_| {});
    let inner = Driven {
        at: (15, "Caller"),
        annotated: Some((16, "Inner")),
        ..DERIVE
    };
    let rows = world.generated_at(world.publish_generated(&[inner], &[(1, "helper")]));
    assert_eq!(rows.len(), 1);
    assert!(rows[0].0.contains("derive(Caller)"), "{}", rows[0].0);
    assert_eq!(rows[0].3.as_ref(), Some(&ids["Inner"]));

    let (world, _) = generated_world(|_| {});
    let misplaced = Driven {
        annotated: Some((7, "struct")),
        ..DERIVE
    };
    let pin = world.publish_generated(&[misplaced], &[(1, "helper")]);
    let rows = world.generated_at(pin);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].3, None);
}

/// Splits the gap line 12's macro is in, as two adjacent ones no single gap of which holds it.
fn split_gap(artifact: &mut trellis::native_evidence::Artifact) {
    let line: usize = GENERATED_USES.lines().take(12).map(|l| l.len() + 1).sum();
    let at = line + "    body".len();
    for family in artifact
        .capability_reports
        .iter_mut()
        .flat_map(|report| &mut report.families)
    {
        if let Some(index) = family
            .gaps
            .iter()
            .position(|gap| gap.range.start < at && at < gap.range.end)
        {
            let mut rest = family.gaps[index].clone();
            rest.range.start = at;
            family.gaps[index].range.end = at;
            family.gaps.insert(index + 1, rest);
        }
    }
}

/// C3's skips: a generated use that is not admitted gives no row and no tally, and blocks the
/// proof of the region it is in. An external name leaves nothing at all.
#[test]
fn an_unadmitted_generated_use_only_blocks_its_region() {
    const EXTERNAL: &str = "rust-analyzer cargo serde 1.0.0 helper().";
    const MISSING: &str = "rust-analyzer cargo fixture 9.9.9 missing().";
    const UNREADABLE: &str = "helper";
    let run = |driven: &[Driven<'_>], definitions: &[(i32, &str)], split: bool| {
        let line = driven[0].at.0 as usize;
        let (world, _) = generated_world(|artifact| {
            if split {
                split_gap(artifact);
            }
        });
        let pin = world.publish_generated(driven, definitions);
        assert_eq!(world.generated_at(pin), [], "no row");
        assert_eq!(world.stored_producer_calls(), (0, 0));
        let coverage =
            serde_json::to_value(world.store.semantic_at(pin).unwrap().coverage).unwrap();
        let reasons: Vec<Value> = coverage
            .as_array()
            .unwrap()
            .iter()
            .map(|row| json!([row["document"]["path"], row["state"], row["reasons"]]))
            .collect();
        let proved = world.regions_at(pin).contains(&line);
        (world.generated_proofs(), proved, reasons)
    };
    let at_12 = |generated, unresolved_local| {
        [Driven {
            generated,
            unresolved_local,
            ..body(12)
        }]
    };
    let one = [(1, "helper")];
    let two = [(1, "helper"), (2, "caller")];
    let helper: &[_] = &[(HELPER, true, "definitionBody")];

    let (proofs, proved, tallies) = run(&at_12(&[], 0), &one, false);
    assert_eq!((proofs, proved), (0, true), "an accounted region is proved");
    let external = [(EXTERNAL, true, "definitionBody")];
    assert_eq!(
        run(&at_12(&external, 0), &one, false),
        (0, true, tallies.clone()),
        "an external name leaves no trace"
    );
    for (what, generated, unresolved) in [
        ("missing", &[(MISSING, true, "definitionBody")][..], 0),
        ("unreadable package", &[(UNREADABLE, true, "generated")], 0),
        ("unresolved local", &[], 1),
    ] {
        assert_eq!(
            run(&at_12(generated, unresolved), &one, false),
            (1, false, tallies.clone()),
            "{what}"
        );
    }
    let (proofs, proved, _) = run(&at_12(helper, 0), &two, false);
    assert_eq!((proofs, proved), (1, false), "ambiguous target");
    // The second definition's range is empty, so the document is admitted without claims.
    let empty = [(1, "helper"), (2, "")];
    let (proofs, proved, _) = run(&at_12(helper, 0), &empty, false);
    assert_eq!((proofs, proved), (0, false), "a capped document");
    let (proofs, _, _) = run(&at_12(helper, 0), &one, true);
    assert_eq!(proofs, 1, "a trigger crossing two gaps");
    let outer = Driven {
        at: (9, "pass!(body!())"),
        generated: &[],
        ..body(9)
    };
    let (proofs, proved, _) = run(&[outer, body(9)], &one, false);
    assert_eq!((proofs, proved), (1, false), "a use in a nested trigger");
}
