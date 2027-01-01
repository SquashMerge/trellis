//! Delta batches on the storage side (#1416): a Trellis run of the qualified test stand-in
//! submits a full batch, then deltas that name it and inherit the documents they do not
//! re-emit. Each admission rule, failure code, freshness case, reuse rule, reconciliation
//! count and GC rule is checked in process, and the delta's effective batch is compared with a
//! full import at the same capture under the amendment's comparison rule.
#![cfg(feature = "test-support")]
use rusqlite::{Connection, OpenFlags};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicBool},
};
use tempfile::TempDir;
use trellis::{
    batch_descriptor::DeltaBase,
    indexer::{IndexOptions, index_workspace_bundle},
    model::IndexPin,
    producer::{
        TrustProfile,
        batch::{self, BatchSpec, DeltaSpec},
        detect::{Resolution, Verification},
        profiles::{self, Target},
        state::{DaemonIdentity, RunOrigin, RunRecord, RunState, StateDir},
    },
    semantic_batch::{
        BatchCounters, BatchLimits, LookupBudget, StageInput, StageOwner,
        descriptor::GenerationOrigin, stage_batch, testing,
    },
    semantic_evidence::{CoverageState, Freshness, Resolution as SemanticResolution},
    semantic_import::{DestinationMutations, join_staged},
    store::Store,
};

use crate::semantic_batch_store::{McpSession, explored};
use crate::semantic_batch_support::{DocSpec, edit_descriptor, edit_page, sha256};

const STUB: &str = "trellis-synthetic-scip";
pub(crate) const SETTINGS: &str =
    "5e7715e7715e7715e7715e7715e7715e7715e7715e7715e7715e7715e7715e77";

/// The stub's SCIP for one JavaScript document: each `NAME(...){` (a function or a class
/// method) or `NAME = () =>` defines `pkg NAME.`, and each other `NAME(` uses it. A `// shares NAME` line gives
/// only symbol information for `pkg NAME.`, as a producer claiming another document's key does
/// (#1611). Output depends only on the document's own text, so an unchanged document has the
/// same output in every run.
fn doc_spec(path: &str, text: &str) -> DocSpec {
    let mut doc = DocSpec::new(path);
    for (line, content) in text.lines().enumerate() {
        if let Some(name) = content.strip_prefix("// shares ") {
            doc = doc.symbol(&format!("pkg {name}."), 17, &[]);
            continue;
        }
        let line = line as i32;
        let bytes = content.as_bytes();
        let trimmed = content.trim_start();
        let method = trimmed.starts_with("class ") || trimmed.starts_with("impl ");
        let mut at = 0;
        while at < bytes.len() {
            if !bytes[at].is_ascii_alphabetic() || (at > 0 && bytes[at - 1].is_ascii_alphanumeric())
            {
                at += 1;
                continue;
            }
            let start = at;
            while at < bytes.len() && bytes[at].is_ascii_alphanumeric() {
                at += 1;
            }
            let name = &content[start..at];
            if content[at..].starts_with(" = () =>") {
                let symbol = format!("pkg {name}.");
                doc = doc
                    .occurrence(&[line, start as i32, at as i32], &[], &symbol, 1)
                    .symbol(&symbol, 0, &[]);
                continue;
            }
            if name == "function" || bytes.get(at) != Some(&b'(') {
                continue;
            }
            let symbol = format!("pkg {name}.");
            let close = content[at..].find(')').map_or(at, |offset| at + offset + 1);
            let defines = content[close..].trim_start().starts_with('{');
            let (start, end) = (start as i32, at as i32);
            if defines {
                doc = doc.occurrence(&[line, start, end], &[], &symbol, 1).symbol(
                    &symbol,
                    if method { 26 } else { 17 },
                    &[],
                );
            } else {
                doc = doc.occurrence(&[line, start, end], &[line, start, end + 2], &symbol, 0);
            }
        }
    }
    doc
}

struct World {
    _state: TempDir,
    _workspace: TempDir,
    root: PathBuf,
    store: Store,
    cancel: Arc<AtomicBool>,
    runs: std::cell::Cell<u32>,
    /// The language the stub's runs cover here; for `typescript`, JavaScript too.
    language: &'static str,
}

/// A run's batch, written and not yet imported.
struct Run {
    id: String,
    dir: PathBuf,
    descriptor: PathBuf,
    sha: String,
}

const FILES: [(&str, &str); 5] = [
    ("src/a.js", "function alpha(){ beta(); }\n"),
    ("src/b.js", "function beta(){ }\n"),
    ("src/c.js", "function gamma(){ }\n"),
    ("src/k.js", "class K { run(){ } }\n"),
    ("src/u.js", "function use(k){ k.run(); }\n"),
];

fn world() -> World {
    world_of(&FILES, "javascript")
}

/// A workspace of `files`, all of `language`, natively published.
fn world_of(files: &[(&str, &str)], language: &'static str) -> World {
    world_with(files, language, false)
}

/// [`world_of`], with the request queue that an MCP session needs if `mcp`.
fn world_with(files: &[(&str, &str)], language: &'static str, mcp: bool) -> World {
    let state = tempfile::tempdir().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    for (path, text) in files {
        write(&root, path, text);
    }
    let store = trellis::testing::retry_admission(|| Store::open_for_tests(state.path(), &root));
    if mcp {
        store.mcp_prepare_virgin_queue_for_tests().unwrap();
    }
    store.set_retention_clock_for_tests(1_000, 0);
    let world = World {
        _state: state,
        _workspace: temp,
        root,
        store,
        cancel: Arc::new(AtomicBool::new(false)),
        runs: std::cell::Cell::new(0),
        language,
    };
    world.publish_native();
    world
}

fn write(root: &Path, path: &str, text: &str) {
    let file = root.join(path);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, text).unwrap();
}

impl World {
    /// The producer whose runs these are: the stub covers no TypeScript, so such a world's
    /// batches are written as scip-typescript's.
    fn target(&self) -> Target {
        match self.language {
            "typescript" => Target::Real(trellis::producer::ProducerName::ScipTypescript),
            _ => Target::Stub,
        }
    }

    fn producer(&self) -> String {
        self.target().pin().unwrap().name
    }

    fn publish_native(&self) {
        let (graph, native, capture) = index_workspace_bundle(
            &IndexOptions::new(self.root.clone()),
            self.store.root_id(),
            &self.cancel,
            |_| {},
        )
        .unwrap();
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

    /// An edit: native N, then the semantic S the checkout worker would run.
    fn edit(&self, edits: &[(&str, Option<&str>)]) {
        for (path, text) in edits {
            match text {
                Some(text) => write(&self.root, path, text),
                None => fs::remove_file(self.root.join(path)).unwrap(),
            }
        }
        self.publish_native();
        self.store
            .catch_up_semantic_for_tests(&self.cancel)
            .unwrap();
    }

    fn head(&self) -> IndexPin {
        self.store.index_baseline().unwrap()
    }

    fn state(&self) -> StateDir {
        let (roots, identity) = self.store.state_topology();
        StateDir::open(roots, identity).unwrap()
    }

    fn index_db(&self) -> PathBuf {
        let (roots, identity) = self.store.state_topology();
        roots.index_db(identity)
    }

    /// Every document of the world's language, as the head's inventory lists them.
    fn sources(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut stack = vec![self.root.join("src")];
        while let Some(dir) = stack.pop() {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                } else if path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|extension| match self.language {
                        "rust" => extension == "rs",
                        "typescript" => ["js", "jsx", "ts", "tsx"].contains(&extension),
                        _ => extension == "js",
                    })
                {
                    let relative = path.strip_prefix(&self.root).unwrap();
                    out.push(relative.to_str().unwrap().to_owned());
                }
            }
        }
        out.sort();
        out
    }

    /// The stub's artifact over `paths` at their current text. Its project root is left empty,
    /// so equal documents give equal artifact bytes in every run.
    fn artifact(&self, paths: &[String]) -> Vec<u8> {
        let docs: Vec<DocSpec> = paths
            .iter()
            .map(|path| doc_spec(path, &fs::read_to_string(self.root.join(path)).unwrap()))
            .collect();
        self.artifact_of(&docs)
    }

    /// The stub's artifact holding exactly `docs`.
    fn artifact_of(&self, docs: &[DocSpec]) -> Vec<u8> {
        use protobuf::Message;
        let fixture = crate::semantic_batch_support::BatchFixture::from_published(
            &self.index_db(),
            &self.root,
        );
        let fixture = match self.target() {
            Target::Stub => fixture.synthetic(),
            Target::Real(_) => fixture.reference(&self.producer()),
        };
        let mut index =
            scip::types::Index::parse_from_bytes(&fixture.scip_bytes(self.language, docs)).unwrap();
        index.metadata.as_mut().unwrap().project_root = String::new();
        if self.language == "typescript" {
            // As scip-typescript writes them: each document takes its source's language.
            for document in &mut index.documents {
                document.language.clear();
            }
        }
        index.write_to_bytes().unwrap()
    }

    /// Writes a stub run's batch over `emitted`, at the head: a full batch, or with `delta`,
    /// a delta on the head selection's base with `delta` as the re-emitted documents. The run
    /// record carries `settings`.
    fn run(
        &self,
        trust: TrustProfile,
        emitted: &[String],
        delta: Option<BTreeSet<String>>,
        settings: Option<&str>,
    ) -> Run {
        self.run_artifact(trust, self.artifact(emitted), delta, settings)
    }

    /// `run` with the given artifact bytes, for example a real producer's.
    fn run_artifact(
        &self,
        trust: TrustProfile,
        artifact: Vec<u8>,
        delta: Option<BTreeSet<String>>,
        settings: Option<&str>,
    ) -> Run {
        self.runs.set(self.runs.get() + 1);
        let id = format!("{:032x}", self.runs.get());
        let row = profiles::row(self.target(), trust).unwrap();
        let state = self.state();
        let dir = fs::canonicalize(state.create_run_dir(&id).unwrap()).unwrap();
        fs::create_dir(dir.join("out")).unwrap();
        fs::write(dir.join(batch::ARTIFACT_PATH), artifact).unwrap();
        state
            .write_run_record(&RunRecord {
                producer: self.producer(),
                ..record(&id, trust, settings)
            })
            .unwrap();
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
        let pin = row.target.pin().unwrap();
        let delta = delta.map(|reemitted| {
            let (sha, revision) = self
                .store
                .head_selection_base_identity(&self.producer())
                .unwrap()
                .expect("a selected base");
            DeltaSpec {
                base: DeltaBase {
                    base_descriptor_sha256: sha,
                    base_source_revision: revision,
                },
                reemitted,
                base_expansions: false,
            }
        });
        let written = self
            .store
            .with_native_reader(self.head(), |reader| {
                batch::write_batch(
                    reader,
                    &BatchSpec {
                        pin: &pin,
                        languages: match self.language {
                            "typescript" => &["javascript", "typescript"],
                            _ => std::slice::from_ref(&self.language),
                        },
                        workspace: &self.root,
                        dir: &dir,
                        generation: batch::run_generation(
                            &profiles::run_generation(&row, &resolution),
                            GenerationOrigin::TrellisRun,
                            &id,
                        ),
                        snapshot: false,
                        delta,
                        nested: None,
                        expansions: None,
                    },
                )
            })
            .unwrap();
        Run {
            id,
            dir,
            descriptor: written.descriptor,
            sha: written.descriptor_sha256,
        }
    }

    fn full(&self) -> Run {
        self.run(
            TrustProfile::Restricted,
            &self.sources(),
            None,
            Some(SETTINGS),
        )
    }

    fn delta(&self, reemitted: &[&str]) -> Run {
        let reemitted: BTreeSet<String> = reemitted.iter().map(|p| (*p).to_owned()).collect();
        let emitted: Vec<String> = reemitted
            .iter()
            .filter(|path| self.root.join(path).exists())
            .cloned()
            .collect();
        self.run(
            TrustProfile::Restricted,
            &emitted,
            Some(reemitted),
            Some(SETTINGS),
        )
    }

    fn stage(&self, run: &Run) -> anyhow::Result<trellis::semantic_batch::AdmittedBatch> {
        self.stage_with(run, &BatchLimits::PRODUCTION)
    }

    fn stage_with(
        &self,
        run: &Run,
        limits: &BatchLimits,
    ) -> anyhow::Result<trellis::semantic_batch::AdmittedBatch> {
        let input =
            StageInput::generated(&self.root, GenerationOrigin::TrellisRun, &run.id, &run.dir)?;
        let request = format!("request-{}", run.id);
        stage_batch(
            &self.store,
            &input,
            StageOwner {
                request_id: &request,
                incarnation: "claim-1",
            },
            &run.descriptor,
            &run.sha,
            limits,
            &mut BatchCounters::default(),
            &self.cancel,
        )
    }

    fn publish_admitted(
        &self,
        admitted: trellis::semantic_batch::AdmittedBatch,
    ) -> anyhow::Result<IndexPin> {
        self.publish_admitted_with(admitted, BatchLimits::PRODUCTION)
    }

    /// Stages and joins `run` under `limits`, then publishes it.
    fn import_with(&self, run: &Run, limits: BatchLimits) -> anyhow::Result<IndexPin> {
        self.publish_admitted_with(self.stage_with(run, &limits)?, limits)
    }

    fn publish_admitted_with(
        &self,
        mut admitted: trellis::semantic_batch::AdmittedBatch,
        limits: BatchLimits,
    ) -> anyhow::Result<IndexPin> {
        let joined = join_staged(
            &mut admitted,
            &self.store,
            self.head(),
            &limits,
            &mut LookupBudget::new(&limits),
            &mut BatchCounters::default(),
            DestinationMutations::default(),
            &self.cancel,
        )?;
        let leader = self.store.publication_for_tests()?;
        self.store.publish_semantic_batch(
            &joined,
            admitted.stage_mut(),
            joined.destination_pin(),
            &leader,
            &self.cancel,
        )
    }

    fn import(&self, run: &Run) -> anyhow::Result<IndexPin> {
        self.publish_admitted(self.stage(run)?)
    }

    /// The `(payload_id, batch_id)` a revision's manifest row of `path` names.
    fn payload(&self, pin: IndexPin, path: &str) -> (i64, i64) {
        let db =
            Connection::open_with_flags(self.index_db(), OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        db.query_row(
            "SELECT c.payload_id,p.batch_id FROM semantic_coverage c JOIN semantic_payloads p ON p.payload_id=c.payload_id WHERE c.revision_id=?1 AND c.producer_id=?2 AND c.path=?3",
            rusqlite::params![
                format!("pin:v1:{}:{}", pin.index_generation, pin.index_revision),
                STUB,
                path
            ],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap()
    }

    /// The descriptor digest of the #632 hold's retained run of the stub.
    fn held(&self) -> String {
        let db = Connection::open_with_flags(
            self.state().path().join("retention.sqlite"),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        db.query_row(
            "SELECT descriptor_sha256 FROM retained_runs WHERE producer=?1",
            [STUB],
            |row| row.get(0),
        )
        .unwrap()
    }
}

pub(crate) fn record(id: &str, trust: TrustProfile, settings: Option<&str>) -> RunRecord {
    RunRecord {
        version: 1,
        run_id: id.to_owned(),
        producer: STUB.to_owned(),
        trust_profile: trust,
        plan_sha256: "0".repeat(64),
        source_revision: "native".into(),
        state: RunState::Done,
        outcome: Some("imported".into()),
        error_code: None,
        daemon: DaemonIdentity::current(),
        process: None,
        request_id: None,
        created_at: 1,
        finished_at: Some(2),
        diagnostics: None,
        group_status: None,
        failure: None,
        origin: RunOrigin::Manual,
        settings_sha256: settings.map(str::to_owned),
        resident: None,
        coverage: None,
        package_projects: None,
        build_output_omitted: None,
        build_scripts_without_output: None,
        build_scripts_scan: None,
        nested_roots: None,
    }
}

fn error_text(error: anyhow::Error) -> String {
    format!("{error:#}")
}

fn assert_delta_base(result: anyhow::Result<impl std::fmt::Debug>) {
    let text = error_text(result.unwrap_err());
    assert!(
        text.contains("InvalidAdmission(\"delta base\")") || text.contains("delta base"),
        "{text}"
    );
}

/// A world with a full base imported at C, then `edits` published as N with S done.
fn based(edits: &[(&str, Option<&str>)]) -> (World, Run, IndexPin) {
    let world = world();
    let base = world.full();
    let base_pin = world.import(&base).unwrap();
    world.edit(edits);
    (world, base, base_pin)
}

const B_EDITED: &str = "function beta(){ return 1; }\n";

// ---------------------------------------------------------------------------------------------
// Import, identity and reuse.
// ---------------------------------------------------------------------------------------------

/// A delta re-emitting the edited document inherits the rest: the selection names the delta
/// and its base, inherited proofs keep the base's artifact and capture C, re-emitted ones name
/// the delta and N, and every tuple is fresh at N (freshness compares against N).
#[test]
fn a_delta_imports_its_effective_batch() {
    let (world, base, _) = based(&[("src/b.js", Some(B_EDITED))]);
    let base_descriptor = descriptor_of(&base.descriptor);
    let delta = world.delta(&["src/b.js"]);
    let pin = world.import(&delta).unwrap();
    let selected = world
        .store
        .selected_batch_for_tests(pin, STUB)
        .unwrap()
        .unwrap();
    assert_eq!(
        selected.base.as_ref().unwrap().source_revision,
        base_descriptor.source_revision
    );
    assert_eq!(selected.deltas_on_base, 1);
    assert_eq!(
        selected.inherited,
        ["src/a.js", "src/c.js", "src/k.js", "src/u.js"]
            .into_iter()
            .map(|path| ("javascript".to_owned(), path.to_owned()))
            .collect::<BTreeSet<_>>()
    );
    let snapshot = world.store.semantic_at(pin).unwrap();
    for row in snapshot
        .coverage
        .iter()
        .filter(|row| row.producer_id == STUB)
    {
        assert_eq!(row.state, CoverageState::Complete, "{row:?}");
    }
    let mut seen = BTreeSet::new();
    for proof in snapshot.provenance.iter().filter(|p| p.producer_id == STUB) {
        let basis = proof.basis.as_ref().unwrap();
        let (revision, artifact) = if proof.document.path == "src/b.js" {
            (
                &selected.descriptor.source_revision,
                &selected.descriptor.artifacts[0].sha256,
            )
        } else {
            (
                &base_descriptor.source_revision,
                &base_descriptor.artifacts[0].sha256,
            )
        };
        assert_eq!(&basis.revision_id, revision, "{proof:?}");
        assert_eq!(&basis.artifact_hash, artifact, "{proof:?}");
        assert_eq!(proof.freshness, Freshness::Fresh, "{proof:?}");
        seen.insert(proof.document.path.clone());
    }
    assert_eq!(seen.len(), FILES.len());
    // The hold stays on the base run (#632).
    assert_eq!(world.held(), base.sha);
}

/// #2093: a delta looks claims up by digest and symbol while it stages, so its stage has those
/// indexes from the start. A full batch builds them after its rows.
#[test]
fn a_delta_keeps_its_stage_indexes_from_the_start() {
    let world = world();
    let base = world.full();
    let built = testing::late_stage_indexes();
    world.import(&base).unwrap();
    assert_eq!(testing::late_stage_indexes(), built + 1);
    world.edit(&[("src/b.js", Some(B_EDITED))]);
    world.stage(&world.delta(&["src/b.js"])).unwrap();
    assert_eq!(testing::late_stage_indexes(), built + 1);
}

/// R1: an inherited document whose D4 key matches reuses its base payload; one whose key
/// misses (a dependency term differs at N) is settled again and keyed by the delta, as is every
/// re-emitted document.
#[test]
fn inherited_documents_reuse_base_payloads_by_key() {
    let world = world();
    let base = world.full();
    let base_pin = world.import(&base).unwrap();
    // Renaming `beta` changes the declaration `alpha`'s call targets: a.js's term differs.
    world.edit(&[("src/b.js", Some("function beta2(){ }\n"))]);
    let delta = world.delta(&["src/b.js"]);
    let pin = world.import(&delta).unwrap();
    let selected = world
        .store
        .selected_batch_for_tests(pin, STUB)
        .unwrap()
        .unwrap();
    let (base_c, base_batch) = world.payload(base_pin, "src/c.js");
    assert_eq!(world.payload(pin, "src/c.js"), (base_c, base_batch));
    assert_eq!(Some(base_batch), selected.base_batch_id);
    let (base_a, _) = world.payload(base_pin, "src/a.js");
    let (delta_a, delta_a_batch) = world.payload(pin, "src/a.js");
    assert_ne!(delta_a, base_a);
    assert_eq!(delta_a_batch, selected.batch_id);
    assert_eq!(world.payload(pin, "src/b.js").1, selected.batch_id);
}

/// #1611 over an inherited document: x.js defines `dup` and y.js also gives its symbol
/// information, so the base artifact shares the key; x.js has no dependency on y.js. Renaming `beta` misses x.js's base payload, so the delta keys x.js's payload, which
/// leaves `dup` out. Deleting y.js then restores `dup` in x.js through S's FULL over the
/// effective batch: the base's retained shared claims decide x.js's restored keys for either
/// candidate batch, so the delta's earlier payload is not reused (the in-S oracle checks hits).
#[test]
fn an_inherited_document_restores_a_shared_key_without_reusing_its_suppressed_payload() {
    let world = world_of(
        &[
            ("src/b.js", "function beta(){ }\n"),
            ("src/x.js", "function dup(){ beta(); }\n"),
            ("src/y.js", "// shares dup\nfunction other(){ }\n"),
        ],
        "javascript",
    );
    world.import(&world.full()).unwrap();
    world.edit(&[("src/b.js", Some("function beta2(){ }\n"))]);
    let delta = world.delta(&["src/b.js"]);
    let pin = world.import(&delta).unwrap();
    let selected = world
        .store
        .selected_batch_for_tests(pin, STUB)
        .unwrap()
        .unwrap();
    let (suppressed, batch) = world.payload(pin, "src/x.js");
    assert_eq!(batch, selected.batch_id);
    let dup = |pin| {
        world
            .store
            .semantic_at(pin)
            .unwrap()
            .symbols
            .iter()
            .any(|row| row.key.symbol == "pkg dup.")
    };
    assert!(!dup(pin));
    world
        .store
        .update_semantic_test_hooks_for_tests(|hooks| hooks.full_oracle = true);
    world.edit(&[("src/y.js", None)]);
    let head = world.head();
    assert!(dup(head));
    assert_ne!(world.payload(head, "src/x.js").0, suppressed);
}

// ---------------------------------------------------------------------------------------------
// The equality oracle.
// ---------------------------------------------------------------------------------------------

/// Each edit step publishes a delta at N, then a full import of the same N, and the two
/// revisions' evidence must be equal under the amendment's comparison rule. The full import is
/// the next step's base: one base, never chained.
#[test]
fn a_delta_equals_a_full_import_at_the_same_capture() {
    let world = world();
    world.import(&world.full()).unwrap();
    type Step = (
        &'static str,
        Vec<(&'static str, Option<&'static str>)>,
        Vec<&'static str>,
    );
    let steps: Vec<Step> = vec![
        (
            "body edit",
            vec![("src/b.js", Some(B_EDITED))],
            vec!["src/b.js"],
        ),
        (
            "signature edit with a dependent",
            vec![("src/b.js", Some("function beta3(){ }\n"))],
            vec!["src/b.js"],
        ),
        (
            "addition",
            vec![("src/d.js", Some("function delta(){ gamma(); }\n"))],
            vec!["src/d.js"],
        ),
        ("deletion", vec![("src/c.js", None)], vec![]),
        (
            "rename",
            vec![
                ("src/d.js", None),
                ("src/e.js", Some("function delta(){ gamma(); }\n")),
            ],
            vec!["src/e.js"],
        ),
        (
            "revert",
            vec![("src/b.js", Some("function beta(){ }\n"))],
            vec!["src/b.js"],
        ),
        (
            "method body edit under an inherited caller",
            vec![("src/k.js", Some("class K { run(){ return 1; } }\n"))],
            vec!["src/k.js"],
        ),
    ];
    for (name, edits, reemitted) in steps {
        world.edit(&edits);
        let delta = world
            .import(&world.delta(&reemitted))
            .unwrap_or_else(|error| panic!("{name}: {error:#}"));
        let full = world.import(&world.full()).unwrap();
        testing::delta_equals_full((&world.store, delta), (&world.store, full), STUB)
            .unwrap_or_else(|error| panic!("{name}: {error:#}"));
    }
}

fn keys(paths: &[&str]) -> BTreeSet<(String, String)> {
    paths
        .iter()
        .map(|path| ("javascript".to_owned(), (*path).to_owned()))
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Names scip-typescript makes up (#1979).
// ---------------------------------------------------------------------------------------------

const MADE_UP: &str = "scip-typescript npm p 1.0.0 src/`d.js`/x0:open().";
const PLAIN: &str = "scip-typescript npm p 1.0.0 src/`p.js`/plain().";

const MADE_UP_FILES: [(&str, &str); 3] = [
    (
        "src/d.js",
        "function one(){ }\nfunction two(){ }\nfunction own(){ one(); }\n",
    ),
    ("src/p.js", "function plain(){ }\nclass Base { }\n"),
    (
        "src/u.js",
        "function use(){ one(); plain(); }\nclass Sub extends Base { }\n",
    ),
];

/// `src/d.js`, which defines [`MADE_UP`] and uses it.
fn made_up_definition() -> DocSpec {
    DocSpec::new("src/d.js")
        .occurrence(&[0, 9, 12], &[], MADE_UP, 1)
        .symbol(MADE_UP, 17, &[])
        .occurrence(&[2, 16, 19], &[], MADE_UP, 0)
}

/// `src/p.js` and `src/u.js`; `base` is the symbol of the class `Base`, and `beside` one more
/// use at the place of the call of `plain`.
fn made_up_uses(base: &str, beside: Option<&str>) -> [DocSpec; 2] {
    let sub = "scip-typescript npm p 1.0.0 src/`u.js`/Sub#";
    let mut uses = DocSpec::new("src/u.js")
        .occurrence(&[0, 16, 19], &[], MADE_UP, 0)
        .occurrence(&[0, 23, 28], &[], PLAIN, 0)
        .occurrence(&[1, 6, 9], &[], sub, 1)
        .occurrence(&[1, 18, 22], &[], base, 0)
        .symbol(sub, 7, &[base]);
    if let Some(symbol) = beside {
        uses = uses.occurrence(&[0, 23, 28], &[], symbol, 0);
    }
    let plain = DocSpec::new("src/p.js")
        .occurrence(&[0, 9, 14], &[], PLAIN, 1)
        .symbol(PLAIN, 17, &[])
        .occurrence(&[1, 6, 10], &[], base, 1)
        .symbol(base, 7, &[]);
    [plain, uses]
}

fn made_up_run(world: &World, docs: &[DocSpec], delta: Option<BTreeSet<String>>) -> Run {
    world.run_artifact(
        TrustProfile::Restricted,
        world.artifact_of(docs),
        delta,
        Some(SETTINGS),
    )
}

/// The resolutions of the reference and the call `spelling` in `path`, which agree.
fn use_resolution(world: &World, pin: IndexPin, path: &str, spelling: &str) -> SemanticResolution {
    let snapshot = world.store.semantic_at(pin).unwrap();
    let reference = snapshot
        .references
        .iter()
        .find(|row| {
            row.document.path == path
                && row.spelling == spelling
                && row.site == trellis::semantic_evidence::ReferenceSite::Use
        })
        .unwrap();
    let calls: Vec<_> = snapshot
        .call_bindings
        .iter()
        .filter(|row| {
            row.join.anchor.document == reference.document
                && row.join.anchor.range == reference.range
        })
        .collect();
    assert!(!calls.is_empty());
    for call in calls {
        assert_eq!(call.resolution, reference.resolution, "{call:?}");
        let named = call.declared_target.is_some() || !call.candidates.is_empty();
        assert_eq!(
            named,
            reference.resolution != SemanticResolution::Unresolved,
            "{call:?}"
        );
    }
    reference.resolution
}

/// A made-up name neither proves a target nor rules one out, whether the evidence defines it or
/// not, also in the document that defines it: its use keeps its place. A target from another
/// claim at the place is lost with it, and so is a relationship. An ordinary name next to it keeps
/// its target. The run's report counts the uses.
#[test]
fn a_made_up_name_has_no_target() {
    use SemanticResolution::{Resolved, Unresolved};
    let plain_base = "scip-typescript npm p 1.0.0 src/`p.js`/Base#";
    let made_up_base = "scip-typescript npm p 1.0.0 src/`p.js`/y0:Base#";
    // Whether the name is defined, whether it is also used at the call of `plain`, the name of
    // `Base`, and then the resolution of that call, the counted uses and the relationships.
    for (defined, beside, base, plain, uncertain, related) in [
        (true, false, plain_base, Resolved, 2, 1),
        (true, true, plain_base, Unresolved, 3, 1),
        (true, false, made_up_base, Resolved, 3, 0),
        // `External` would rule the calls out.
        (false, false, plain_base, Resolved, 2, 1),
    ] {
        let case = format!("defined: {defined}, beside: {beside}, {base}");
        let mut own = made_up_definition();
        if !defined {
            own.occurrences.retain(|occurrence| occurrence.roles == 0);
            own.symbols.clear();
        }
        let mut docs = vec![own];
        docs.extend(made_up_uses(base, beside.then_some(MADE_UP)));
        let world = world_of(&MADE_UP_FILES, "javascript");
        let run = made_up_run(&world, &docs, None);
        let pin = world.import(&run).unwrap();
        for (path, spelling, expected) in [
            ("src/d.js", "one", Unresolved),
            ("src/u.js", "one", Unresolved),
            ("src/u.js", "plain", plain),
        ] {
            let found = use_resolution(&world, pin, path, spelling);
            assert_eq!(found, expected, "{case}: {path} {spelling}");
        }
        let report = report_languages(&world, pin, &run);
        assert_eq!(report[0]["uncertainUses"], uncertain, "{case}: {report}");
        let relationships = &world.store.semantic_at(pin).unwrap().type_relationships;
        assert_eq!(relationships.len(), related, "{case}");
    }
}

/// A token that the producer calls a definition is stored as a use where Trellis has no
/// declaration, as the key of `{ open: 2 }` and the shorthand `{ open }`. Its made-up name is no
/// use, so it gives the token no target, also when it is a declaration's name too, and it doesn't
/// take the target of the variable that the shorthand reads. A made-up name that is used there
/// does.
#[test]
fn a_made_up_definition_leaves_the_variable_of_a_shorthand_its_target() {
    use SemanticResolution::{Resolved, Unresolved};
    let variable = "scip-typescript npm p 1.0.0 src/`p.js`/open().";
    for (second, role, expected) in [
        ("open: 2", 1, Unresolved),
        ("open", 1, Resolved),
        ("open", 0, Unresolved),
    ] {
        let text = format!("const k1 = {{ open(){{ return 1; }} }};\nconst k2 = {{ {second} }};\n");
        let files = [("src/d.js", &*text), ("src/p.js", "function open(){ }\n")];
        let world = world_of(&files, "javascript");
        let mut own = DocSpec::new("src/d.js")
            .occurrence(&[0, 13, 17], &[], MADE_UP, 1)
            .occurrence(&[1, 13, 17], &[], MADE_UP, role);
        if second == "open" {
            own = own.occurrence(&[1, 13, 17], &[], variable, 0);
        }
        let docs = [
            own,
            DocSpec::new("src/p.js")
                .occurrence(&[0, 9, 13], &[], variable, 1)
                .symbol(variable, 17, &[]),
        ];
        let run = made_up_run(&world, &docs, None);
        let pin = world.import(&run).unwrap();
        let snapshot = world.store.semantic_at(pin).unwrap();
        let start = text.rfind("open").unwrap();
        let found: Vec<_> = snapshot
            .references
            .iter()
            .filter(|row| row.document.path == "src/d.js" && row.range.start == start)
            .collect();
        let case = format!("{second}, role {role}: {found:?}");
        assert_eq!(found.len(), 1, "{case}");
        assert_eq!(found[0].resolution, expected, "{case}");
        match &found[0].declared_target {
            Some(trellis::semantic_evidence::Target::Internal { document, .. }) => {
                assert_eq!(
                    (expected, &*document.path),
                    (Resolved, "src/p.js"),
                    "{case}"
                )
            }
            target => assert_eq!((expected, target), (Unresolved, &None), "{case}"),
        }
        let report = report_languages(&world, pin, &run);
        assert_eq!(report[0]["uncertainUses"], 1 - role, "{case}: {report}");
    }
}

// ---------------------------------------------------------------------------------------------
// Names in several files (#1995).
// ---------------------------------------------------------------------------------------------

const SHARED: &str = "scip-typescript npm p 1.0.0 src/`index.js`/run().";

/// A run over `docs`. Its artifact names the run, since one that an earlier run wrote too is refused.
fn shared_run(world: &World, docs: &[DocSpec], delta: Option<BTreeSet<String>>) -> Run {
    use protobuf::Message;
    let mut index = scip::types::Index::parse_from_bytes(&world.artifact_of(docs)).unwrap();
    let tool = index.metadata.as_mut().unwrap().tool_info.as_mut().unwrap();
    tool.arguments.push(world.runs.get().to_string());
    let artifact = index.write_to_bytes().unwrap();
    world.run_artifact(TrustProfile::Restricted, artifact, delta, Some(SETTINGS))
}

/// What the producer writes for the files of `a_delta_follows_a_name_in_several_files`. `b.js`
/// defines [`SHARED`] where Trellis measures no declaration if it starts with `let`, and has an
/// invalid range, which leaves it out, if it says `left out`.
fn shared_docs(world: &World, paths: &[String]) -> Vec<DocSpec> {
    let mut docs = Vec::new();
    for path in paths {
        let text = fs::read_to_string(world.root.join(path)).unwrap();
        let mut doc = DocSpec::new(path);
        doc = match path.as_str() {
            "src/u.js" => doc.occurrence(&[0, 16, 19], &[], SHARED, 0),
            "src/z.js" => doc.occurrence(&[0, 9, 14], &[], PLAIN, 1),
            _ => {
                if text.starts_with("let") {
                    doc.occurrence(&[0, 8, 11], &[], SHARED, 1)
                } else {
                    doc.occurrence(&[0, 9, 12], &[], SHARED, 1)
                        .symbol(SHARED, 17, &[])
                }
            }
        };
        if text.contains("left out") {
            doc = doc.occurrence(&[0, 10, 0, 9], &[], "local 1", 0);
        }
        docs.push(doc);
    }
    docs
}

/// Each step edits one file and imports a delta that emits only that file. It emits both files that
/// define the name if both are measured: a document whose symbol record another one of the same
/// artifact repeats says so (#1602). The caller in `u.js` isn't emitted again, and still loses or
/// gets back its target with the definitions of the name, as in a full run of the same files. The
/// evidence that follows a native edit agrees.
#[test]
fn a_delta_follows_a_name_in_several_files() {
    use SemanticResolution::{Ambiguous, Resolved, Unresolved};
    let measured = "function run(){ }\n";
    let other = "function run(){ } // again\n";
    let split = "let x = run;\n";
    let left_out = "function run(){ } // left out\n";
    let world = world_of(
        &[
            ("src/a.js", measured),
            ("src/b.js", measured),
            ("src/u.js", "function use(){ run(); }\n"),
            ("src/z.js", "function plain(){ }\n"),
        ],
        "javascript",
    );
    let full = |world: &World| shared_run(world, &shared_docs(world, &world.sources()), None);
    let pin = world.import(&full(&world)).unwrap();
    assert_eq!(use_resolution(&world, pin, "src/u.js", "run"), Ambiguous);
    for (step, path, text, expected) in [
        ("left out", "src/b.js", Some(left_out), Unresolved),
        (
            "an unrelated file",
            "src/z.js",
            Some("function plain(){ return 1; }\n"),
            Unresolved,
        ),
        (
            "the file that supplies it",
            "src/a.js",
            Some(other),
            Unresolved,
        ),
        ("comes back", "src/b.js", Some(other), Ambiguous),
        ("not measured", "src/b.js", Some(split), Unresolved),
        (
            "an unrelated file again",
            "src/z.js",
            Some("function plain(){ return 2; }\n"),
            Unresolved,
        ),
        ("measured again", "src/b.js", Some(measured), Ambiguous),
        ("left out again", "src/b.js", Some(left_out), Unresolved),
        ("removed", "src/b.js", None, Resolved),
        ("added, not measured", "src/b.js", Some(split), Unresolved),
        ("removed again", "src/b.js", None, Resolved),
    ] {
        world.edit(&[(path, text)]);
        let emitted: BTreeSet<String> = match text {
            Some(_) if expected == Ambiguous => ["src/a.js", "src/b.js"].map(String::from).into(),
            Some(_) => [path.to_owned()].into(),
            None => BTreeSet::new(),
        };
        let mut covered = emitted.clone();
        covered.insert(path.to_owned());
        let run = shared_run(
            &world,
            &shared_docs(&world, &emitted.into_iter().collect::<Vec<_>>()),
            Some(covered),
        );
        let delta = world.import(&run).unwrap();
        assert_eq!(
            use_resolution(&world, delta, "src/u.js", "run"),
            expected,
            "{step}"
        );
        let counted = report_languages(&world, delta, &run);
        // A native edit of a file without the name joins the delta's evidence again.
        world.edit(&[("src/w.js", Some(&format!("function w(){{ }} // {step}\n")))]);
        let head = world.head();
        assert_eq!(
            use_resolution(&world, head, "src/u.js", "run"),
            expected,
            "{step}, edited"
        );
        world.edit(&[("src/w.js", None)]);
        let run = full(&world);
        let pin = world.import(&run).unwrap();
        testing::delta_equals_full((&world.store, delta), (&world.store, pin), STUB)
            .unwrap_or_else(|error| panic!("{step}: {error:#}"));
        assert_eq!(report_languages(&world, pin, &run), counted, "{step}");
    }
}

/// The coverage state of `path` and its count of uses that Trellis has no place for.
fn other_gaps(world: &World, pin: IndexPin, path: &str) -> (CoverageState, u64) {
    let snapshot = world.store.semantic_at(pin).unwrap();
    let row = snapshot
        .coverage
        .iter()
        .find(|row| row.document_path == path)
        .unwrap();
    (row.state, row.reasons.as_ref().map_or(0, |r| r.other))
}

/// The gaps of the file-level references of `path` at `pin`, by cause.
fn file_reference_gaps(world: &World, pin: IndexPin, path: &str) -> Vec<(&'static str, u64)> {
    let (native, _) = world.store.retained_native_snapshot_at(pin).unwrap();
    let key = trellis::native_evidence::DocumentKey {
        source_set_id: native.revision.source_set_id,
        language: "javascript".into(),
        path: path.into(),
    };
    let response = world.store.evidence_response().unwrap();
    let gaps = response
        .architecture_reference_gaps(pin, &[key], &mut || Ok(()))
        .unwrap();
    assert_eq!(gaps.documents, gaps.samples.len() as u64);
    assert!(
        gaps.samples
            .iter()
            .all(|gap| gap.path == path && gap.line == 1)
    );
    gaps.causes()
}

/// Publishes an edit without the semantic work that follows it, so the evidence at the returned
/// head is still pending.
fn edit_without_catch_up(world: &World, path: &str, text: &str) -> IndexPin {
    write(&world.root, path, text);
    world.publish_native();
    let head = world.head();
    let db =
        Connection::open_with_flags(world.index_db(), OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let pending: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM semantic_projection_origins WHERE revision_id=?1)",
            [format!(
                "pin:v1:{}:{}",
                head.index_generation, head.index_revision
            )],
            |row| row.get(0),
        )
        .unwrap();
    assert!(pending);
    head
}

/// Trellis measures no reference and no call at the string in `box["open"]()`. A use of a made-up
/// name there is a gap of its file: after the run, after a native edit of another file, and when a
/// delta inherits the file. A use of an ordinary name is none. The file-level references of the
/// file have the same gap, also while the evidence of an edit is pending. An edit of the file
/// itself leaves the old use behind.
#[test]
fn an_uncertain_use_without_a_measured_place_is_a_gap_of_its_file() {
    let uses = "function use(box){ box[\"open\"](); }\n";
    for (symbol, expected) in [
        (MADE_UP, (CoverageState::Partial, 1)),
        (PLAIN, (CoverageState::Complete, 0)),
    ] {
        let file_gaps = if expected.1 == 0 {
            vec![]
        } else {
            vec![("other", 1)]
        };
        let files = [MADE_UP_FILES[0], MADE_UP_FILES[1], ("src/u.js", uses)];
        let world = world_of(&files, "javascript");
        let docs = [
            made_up_definition(),
            DocSpec::new("src/p.js")
                .occurrence(&[0, 9, 14], &[], PLAIN, 1)
                .symbol(PLAIN, 17, &[]),
            DocSpec::new("src/u.js").occurrence(&[0, 23, 29], &[], symbol, 0),
        ];
        let run = made_up_run(&world, &docs, None);
        let pin = world.import(&run).unwrap();
        assert_eq!(other_gaps(&world, pin, "src/u.js"), expected, "{symbol}");
        assert_eq!(file_reference_gaps(&world, pin, "src/u.js"), file_gaps);
        let report = report_languages(&world, pin, &run);
        // `src/d.js` uses the made-up name too, at a measured place.
        assert_eq!(report[0]["uncertainUses"], 1 + expected.1, "{report}");
        let plain = format!("{}// edited\n", MADE_UP_FILES[1].1);
        let pending = edit_without_catch_up(&world, "src/p.js", &plain);
        assert_eq!(file_reference_gaps(&world, pending, "src/u.js"), file_gaps);
        world
            .store
            .catch_up_semantic_for_tests(&world.cancel)
            .unwrap();
        let head = world.head();
        assert_eq!(other_gaps(&world, head, "src/u.js"), expected, "{symbol}");
        assert_eq!(file_reference_gaps(&world, head, "src/u.js"), file_gaps);
        let reemitted = BTreeSet::from(["src/p.js".to_owned()]);
        let delta = made_up_run(&world, &docs[1..2], Some(reemitted));
        let pin = world.import(&delta).unwrap();
        assert_eq!(other_gaps(&world, pin, "src/u.js"), expected, "{symbol}");
        assert_eq!(file_reference_gaps(&world, pin, "src/u.js"), file_gaps);
        let pending = edit_without_catch_up(&world, "src/u.js", "function use(){ }\n");
        assert_eq!(file_reference_gaps(&world, pending, "src/u.js"), []);
    }
}

/// The `languages` tallies of the report `pin` holds for `run`.
fn report_languages(world: &World, pin: IndexPin, run: &Run) -> serde_json::Value {
    world
        .store
        .semantic_batch_report_at(pin, &run.sha)
        .unwrap()
        .unwrap()["languages"]
        .clone()
}

/// #1656: a one-file body edit settles only the edited document and the one that calls into
/// it; every other inherited document keeps its head tuple. The delta's evidence and its
/// report's tallies still equal a full import of the same capture.
#[test]
fn a_one_file_delta_settles_only_the_affected_documents() {
    let (world, _, _) = based(&[("src/b.js", Some(B_EDITED))]);
    let _ = testing::take_settled_documents();
    let delta_run = world.delta(&["src/b.js"]);
    let delta = world.import(&delta_run).unwrap();
    let work = testing::take_settled_documents();
    // a.js calls `beta`, which b.js defines: its rows name b.js, and its claims name a
    // symbol b.js gives presence to.
    assert_eq!(work.settled, keys(&["src/a.js", "src/b.js"]));
    assert_eq!(work.copied, keys(&["src/c.js", "src/k.js", "src/u.js"]));
    let full_run = world.full();
    let full = world.import(&full_run).unwrap();
    testing::delta_equals_full((&world.store, delta), (&world.store, full), STUB).unwrap();
    assert_eq!(
        report_languages(&world, delta, &delta_run),
        report_languages(&world, full, &full_run)
    );
}

/// #1656 over a selected delta: the next delta on the same base re-emits both edited
/// documents, settles them and their callers, and copies the rest from the head, which the
/// earlier delta published. It still equals a full import of its capture.
#[test]
fn a_delta_after_a_delta_copies_from_the_head() {
    let (world, _, _) = based(&[("src/b.js", Some(B_EDITED))]);
    world.import(&world.delta(&["src/b.js"])).unwrap();
    world.edit(&[("src/k.js", Some("class K { run(){ return 1; } }\n"))]);
    let _ = testing::take_settled_documents();
    let delta_run = world.delta(&["src/b.js", "src/k.js"]);
    let delta = world.import(&delta_run).unwrap();
    let work = testing::take_settled_documents();
    assert_eq!(
        work.settled,
        keys(&["src/a.js", "src/b.js", "src/k.js", "src/u.js"])
    );
    assert_eq!(work.copied, keys(&["src/c.js"]));
    let full_run = world.full();
    let full = world.import(&full_run).unwrap();
    testing::delta_equals_full((&world.store, delta), (&world.store, full), STUB).unwrap();
    assert_eq!(
        report_languages(&world, delta, &delta_run),
        report_languages(&world, full, &full_run)
    );
}

/// #1656 over a base artifact the delta inherits nothing from: y.js alone fills artifact 1 and
/// gives the only symbol information for `pkg shared.`, which x.js (artifact 0) calls with no
/// dependency row on y.js. Re-emitting y.js without it drops that information, so x.js must be
/// settled, not copied: the skipped artifact's old presence is still read.
#[test]
fn a_wholly_replaced_base_artifact_still_names_its_old_symbols() {
    let world = world_of(
        &[
            ("src/x.js", "function main(){ shared(); }\n"),
            ("src/y.js", "// shares shared\nfunction other(){ }\n"),
            ("src/z.js", "function zed(){ }\n"),
        ],
        "javascript",
    );
    let base_pin = world
        .import(&split(&world, world.full(), &["src/y.js"]))
        .unwrap();
    let (x_payload, _) = world.payload(base_pin, "src/x.js");
    let db =
        Connection::open_with_flags(world.index_db(), OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let names_y: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM semantic_projection_dependencies WHERE payload_id=?1 AND path='src/y.js')",
            [x_payload],
            |row| row.get(0),
        )
        .unwrap();
    assert!(!names_y, "x.js's base payload must not depend on y.js");
    drop(db);
    world.edit(&[("src/y.js", Some("function other(){ }\n"))]);
    let _ = testing::take_settled_documents();
    let delta = world.import(&world.delta(&["src/y.js"])).unwrap();
    let work = testing::take_settled_documents();
    assert_eq!(work.settled, keys(&["src/x.js", "src/y.js"]));
    assert_eq!(work.copied, keys(&["src/z.js"]));
    let full = world.import(&world.full()).unwrap();
    testing::delta_equals_full((&world.store, delta), (&world.store, full), STUB).unwrap();
}

/// #1656 and #1665 through S: after the delta of `a_wholly_replaced_base_artifact_...` an
/// unrelated native edit makes S re-join the delta's effective batch. x.js, which the delta
/// affected, stays off its base key there too, so its call is external, as FULL settles it,
/// not the base payload's unresolved one.
#[test]
fn a_rejoin_after_an_affected_delta_keeps_its_documents_off_their_base_keys() {
    let world = world_of(
        &[
            ("src/x.js", "function main(){ shared(); }\n"),
            ("src/y.js", "// shares shared\nfunction other(){ }\n"),
            ("src/z.js", "function zed(){ }\n"),
        ],
        "javascript",
    );
    let base_pin = world
        .import(&split(&world, world.full(), &["src/y.js"]))
        .unwrap();
    let (base_x, _) = world.payload(base_pin, "src/x.js");
    world.edit(&[("src/y.js", Some("function other(){ }\n"))]);
    world.import(&world.delta(&["src/y.js"])).unwrap();
    world.edit(&[("src/z.js", Some("function zed(){ return 1; }\n"))]);
    let head = world.head();
    assert!(
        world
            .store
            .selected_batch_for_tests(head, STUB)
            .unwrap()
            .unwrap()
            .base
            .is_some()
    );
    assert_ne!(world.payload(head, "src/x.js").0, base_x);
    let calls: Vec<_> = world
        .store
        .semantic_at(head)
        .unwrap()
        .call_bindings
        .into_iter()
        .filter(|call| call.join.anchor.document.path == "src/x.js")
        .collect();
    assert!(!calls.is_empty());
    for call in calls {
        assert_eq!(call.resolution, SemanticResolution::External, "{call:?}");
    }
}

/// The wholly-replaced-artifact world of `a_wholly_replaced_base_artifact_...`, with its base
/// imported and y.js edited; returns the world and the delta to import.
fn replaced_artifact_world() -> (World, Run) {
    let world = world_of(
        &[
            ("src/x.js", "function main(){ shared(); }\n"),
            ("src/y.js", "// shares shared\nfunction other(){ }\n"),
            ("src/z.js", "function zed(){ }\n"),
        ],
        "javascript",
    );
    world
        .import(&split(&world, world.full(), &["src/y.js"]))
        .unwrap();
    world.edit(&[("src/y.js", Some("function other(){ }\n"))]);
    let delta = world.delta(&["src/y.js"]);
    (world, delta)
}

/// #1656: the copy analysis is optional. Past its own allowance (here none), the delta still
/// imports, settles every document, copies nothing and equals FULL.
#[test]
fn a_copy_analysis_past_its_allowance_copies_nothing() {
    let (world, delta) = replaced_artifact_world();
    testing::set_delta_scan_allowance(Some(0));
    let _ = testing::take_settled_documents();
    let imported = world.import(&delta);
    testing::set_delta_scan_allowance(None);
    let pin = imported.unwrap();
    let work = testing::take_settled_documents();
    assert!(work.copied.is_empty(), "{work:?}");
    assert_eq!(work.settled, keys(&["src/x.js", "src/y.js", "src/z.js"]));
    let full = world.import(&world.full()).unwrap();
    testing::delta_equals_full((&world.store, pin), (&world.store, full), STUB).unwrap();
}

/// #1656: under tightened admission and join limits, the copy analysis never makes a delta
/// fail that imports without it (allowance none). It may let one through that fails without
/// it, since a copy skips its document's settlement.
#[test]
fn the_copy_analysis_never_fails_a_delta_the_batch_fits() {
    type Field = fn(&mut BatchLimits) -> &mut u64;
    let fields: [(&str, Field); 7] = [
        ("candidates", |l| &mut l.candidates),
        ("wire_fields", |l| &mut l.wire_fields),
        ("unit_expansion_bytes", |l| &mut l.unit_expansion_bytes),
        ("staged_rows", |l| &mut l.staged_rows),
        ("lookup_steps", |l| &mut l.lookup_steps),
        ("staging_bytes", |l| &mut l.staging_bytes),
        ("disk_growth_bytes", |l| &mut l.disk_growth_bytes),
    ];
    let attempt = |limits: BatchLimits, allowance: Option<u64>| {
        let (world, delta) = replaced_artifact_world();
        testing::set_delta_scan_allowance(allowance);
        let imported = world.import_with(&delta, limits);
        testing::set_delta_scan_allowance(None);
        imported.is_ok()
    };
    for (name, field) in fields {
        let mut outcomes = BTreeSet::new();
        for shift in (2..=26).step_by(2) {
            let mut limits = BatchLimits::PRODUCTION;
            *field(&mut limits) = 1u64 << shift;
            let without = attempt(limits.clone(), Some(0));
            let with = attempt(limits, None);
            assert!(
                with || !without,
                "{name} = 2^{shift}: imports without the copy analysis, fails with it"
            );
            outcomes.insert(without);
        }
        assert_eq!(
            outcomes.len(),
            2,
            "{name}: the sweep must include a limit the delta fits and one it does not"
        );
    }
}

/// #1656: the copy analysis keeps its scratch in memory, so with it on the stage file is never
/// larger than with it off (allowance none), also when the analysis gives up after staging
/// some candidates.
#[test]
fn the_copy_analysis_never_grows_the_stage() {
    // Enough inherited documents that their candidates span several scratch pages.
    let files: Vec<(String, String)> = (0..48)
        .map(|n| {
            (
                format!("src/f{n:02}.js"),
                format!("function f{n:02}(){{ }}\n"),
            )
        })
        .chain([("src/b.js".to_owned(), "function beta(){ }\n".to_owned())])
        .collect();
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    let stage_bytes = |allowance: Option<u64>| {
        let world = world_of(&files, "javascript");
        world.import(&world.full()).unwrap();
        world.edit(&[("src/b.js", Some(B_EDITED))]);
        let bytes = std::rc::Rc::new(std::cell::Cell::new(0i64));
        let seen = bytes.clone();
        testing::before_join_closure(move |conn| {
            let pages: i64 = conn
                .query_row("PRAGMA main.page_count", [], |row| row.get(0))
                .unwrap();
            let size: i64 = conn
                .query_row("PRAGMA main.page_size", [], |row| row.get(0))
                .unwrap();
            seen.set(pages * size);
        });
        testing::set_delta_scan_allowance(allowance);
        let _ = testing::take_scan_give_ups();
        let imported = world.import(&world.delta(&["src/b.js"]));
        testing::set_delta_scan_allowance(None);
        imported.unwrap();
        (bytes.get(), testing::take_scan_give_ups())
    };
    let (off, _) = stage_bytes(Some(0));
    let mut partway = false;
    for allowance in (0..=64).map(|kib| Some(kib * 1024)).chain([None]) {
        let (on, give_ups) = stage_bytes(allowance);
        assert!(
            on <= off,
            "allowance {allowance:?}: stage {on} bytes, off {off}"
        );
        partway |= give_ups.iter().any(|staged| *staged > 0);
    }
    assert!(
        partway,
        "some allowance must give up after staging candidates"
    );
}

/// #1656: SQLite enforces the scratch's allowance. With 32 KiB and a re-emitted document whose
/// presence symbols alone take more, the bulk insert is refused mid-statement with the scratch
/// at its cap, the analysis gives up, and the delta imports, copies nothing and equals FULL.
#[test]
fn the_scratch_cap_refuses_a_symbol_population_past_the_allowance() {
    let big: String = (0..3000)
        .map(|n| format!("function generated{n:05}(){{ }}\n"))
        .collect();
    let world = world_of(
        &[
            ("src/big.js", big.as_str()),
            ("src/x.js", "function main(){ }\n"),
            ("src/z.js", "function zed(){ }\n"),
        ],
        "javascript",
    );
    world.import(&world.full()).unwrap();
    world.edit(&[("src/big.js", Some(&format!("{big}function tail(){{ }}\n")))]);
    testing::set_delta_scan_allowance(Some(32 * 1024));
    let _ = testing::take_scratch_full();
    let _ = testing::take_settled_documents();
    let imported = world.import(&world.delta(&["src/big.js"]));
    testing::set_delta_scan_allowance(None);
    let pin = imported.unwrap();
    let full_writes = testing::take_scratch_full();
    assert!(!full_writes.is_empty(), "the bulk insert must hit the cap");
    for (pages, cap, size) in &full_writes {
        assert!(pages <= cap, "scratch {pages} pages past its cap {cap}");
        assert!(cap * size <= 32 * 1024, "cap {cap} pages of {size} bytes");
    }
    let work = testing::take_settled_documents();
    assert!(work.copied.is_empty(), "{work:?}");
    let full = world.import(&world.full()).unwrap();
    testing::delta_equals_full((&world.store, pin), (&world.store, full), STUB).unwrap();
}

/// #1656: a cancel during the copy walk ends the join typed `cancelled`, and nothing
/// publishes.
#[test]
fn a_cancelled_copy_walk_publishes_nothing() {
    let (world, _, _) = based(&[("src/b.js", Some(B_EDITED))]);
    let head = world.head();
    let cancel = world.cancel.clone();
    testing::before_delta_copy(move || cancel.store(true, std::sync::atomic::Ordering::Release));
    let error = world.import(&world.delta(&["src/b.js"])).unwrap_err();
    assert!(
        format!("{error:#}").to_lowercase().contains("cancelled"),
        "{error:#}"
    );
    world
        .cancel
        .store(false, std::sync::atomic::Ordering::Release);
    assert_eq!(world.head(), head);
}

/// A direct call to a method another document declares keeps its `direct` while that document
/// is unchanged since the capture, and every read demotes it otherwise (#1279). An inherited
/// caller's base payload names the target's hash at C, so it is reused only while the target is
/// also unchanged at N; here it is not, and the delta still equals the full import.
#[test]
fn a_capture_bound_call_into_a_reemitted_document_equals_a_full_import() {
    let world = world_of(
        &[
            (
                "src/lib.rs",
                "pub struct K;\nimpl K { pub fn run(&self) {} }\n",
            ),
            ("src/u.rs", "pub fn use_k(k: &K) { k.run(); }\n"),
        ],
        "rust",
    );
    let base = world.import(&world.full()).unwrap();
    let direct = |pin: IndexPin| {
        world
            .store
            .semantic_at(pin)
            .unwrap()
            .call_bindings
            .iter()
            .filter(|call| call.join.anchor.document.path == "src/u.rs")
            .map(|call| format!("{:?}", call.dispatch))
            .collect::<Vec<_>>()
    };
    assert_eq!(direct(base), ["Direct"], "the fixture's call is direct");
    world.edit(&[(
        "src/lib.rs",
        Some("pub struct K;\nimpl K { pub fn run(&self) { let _ = 1; } }\n"),
    )]);
    let delta = world.import(&world.delta(&["src/lib.rs"])).unwrap();
    let full = world.import(&world.full()).unwrap();
    assert_eq!(direct(delta), direct(full));
    testing::delta_equals_full((&world.store, delta), (&world.store, full), STUB).unwrap();
}

/// #2016: a delta that re-emits a `const`'s file, now with a `let`, settles its unchanged caller
/// again without the proof, and one with another `const` proves it again. Before each delta, the
/// changed file alone has no proof.
#[test]
fn a_delta_proves_a_function_constant_by_its_new_text() {
    const LET: &str = "export let run = () => 1;\n";
    const CONST: &str = "export const run = () => 1;\n";
    const OTHER: &str = "export const run = () => 2;\n";
    let world = world_of(
        &[
            ("src/user.ts", "function use(){ run(); }\n"),
            ("src/lib.ts", CONST),
        ],
        "typescript",
    );
    let dispatch = |pin: IndexPin| {
        let semantic = world.store.semantic_at(pin).unwrap();
        let mut calls = semantic
            .call_bindings
            .iter()
            .filter(|call| call.join.anchor.document.path == "src/user.ts");
        let call = calls.next().unwrap();
        assert!(calls.next().is_none());
        assert_eq!(call.resolution, SemanticResolution::Resolved);
        format!("{:?}", call.dispatch)
    };
    let base = world.import(&world.full()).unwrap();
    assert_eq!(dispatch(base), "Direct");
    for (text, expected) in [(LET, "Unknown"), (OTHER, "Direct")] {
        world.edit(&[("src/lib.ts", Some(text))]);
        assert_eq!(dispatch(world.head()), "Unknown");
        let delta = world.import(&world.delta(&["src/lib.ts"])).unwrap();
        assert_eq!(dispatch(delta), expected);
        let full = world.import(&world.full()).unwrap();
        assert_eq!(dispatch(full), expected);
        testing::delta_equals_full(
            (&world.store, delta),
            (&world.store, full),
            &world.producer(),
        )
        .unwrap();
    }
}

/// #2005: a JavaScript call into `twin.ts` is direct only if neither the capture of its own
/// evidence nor the delta's has `twin.js`. A delta that adds or removes that file settles the
/// inherited JavaScript caller, and still copies the TypeScript one, whose call stays direct.
#[test]
fn a_javascript_twin_added_or_removed_by_a_delta_leaves_no_old_proof() {
    for (typescript, javascript) in [
        ("src/twin.ts", "src/twin.js"),
        // #2060
        ("src/twin.ts", "src/twin.jsx"),
        ("src/twin.tsx", "src/twin.jsx"),
    ] {
        twin_added_or_removed(typescript, javascript);
    }
}

fn twin_added_or_removed(typescript: &str, javascript: &str) {
    let world = world_of(
        &[
            ("src/js.js", "function fromJs(){ run(); }\n"),
            ("src/ts.ts", "function fromTs(){ run(); }\n"),
            (typescript, "function run(){ }\n"),
        ],
        "typescript",
    );
    let calls = |pin: IndexPin| {
        let semantic = world.store.semantic_at(pin).unwrap();
        ["src/js.js", "src/ts.ts"].map(|path| {
            let call = semantic
                .call_bindings
                .iter()
                .find(|call| call.join.anchor.document.path == path)
                .unwrap();
            assert_eq!(call.resolution, SemanticResolution::Resolved, "{call:?}");
            let proof = semantic
                .provenance
                .iter()
                .find(|proof| proof.id == call.provenance_id)
                .unwrap();
            (format!("{:?}", call.dispatch), proof.freshness)
        })
    };
    let fresh =
        |[js, ts]: [&str; 2]| [js, ts].map(|dispatch| (dispatch.to_owned(), Freshness::Fresh));
    let base = world.import(&world.full()).unwrap();
    assert_eq!(calls(base), fresh(["Direct", "Direct"]));
    let delta = |edit: Option<&str>, reemitted: &[&str]| {
        world.edit(&[(javascript, edit)]);
        assert_ne!(calls(world.head())[0].1, Freshness::Fresh);
        let _ = testing::take_settled_documents();
        let pin = world.import(&world.delta(reemitted)).unwrap();
        let work = testing::take_settled_documents();
        let copied = |language: &str, path: &str| {
            work.copied
                .contains(&(language.to_owned(), path.to_owned()))
        };
        assert!(!copied("javascript", "src/js.js"), "{work:?}");
        assert!(copied("typescript", "src/ts.ts"), "{work:?}");
        pin
    };
    let added = delta(Some("function other(){ }\n"), &[javascript]);
    assert_eq!(calls(added), fresh(["Unknown", "Direct"]));
    let full = world.import(&world.full()).unwrap();
    testing::delta_equals_full(
        (&world.store, added),
        (&world.store, full),
        &world.producer(),
    )
    .unwrap();
    // The caller's evidence is still that of the capture with `twin.js`.
    let removed = delta(None, &[]);
    assert_eq!(calls(removed), fresh(["Unknown", "Direct"]));
    // Catching up replays the stored batches, and each settled result equals a new one.
    world
        .store
        .update_semantic_test_hooks_for_tests(|hooks| hooks.full_oracle = true);
    let followed = |name: &str| {
        let graph = world.store.graph().unwrap();
        let seed = &graph
            .nodes
            .iter()
            .find(|node| node.name == name)
            .unwrap()
            .id;
        let query = serde_json::json!({"seed":seed,"depth":2,"maxNodes":9});
        let query = serde_json::from_value(query).unwrap();
        world.store.query_view(&query).unwrap().unwrap().nodes.len() - 1
    };
    write(&world.root, "src/later.ts", "function later(){ }\n");
    world.publish_native();
    assert_eq!(["fromJs", "fromTs"].map(followed), [0, 1]);
    let edited = [
        "function run(){ return 1; }\n",
        "function run(){ return 2; }\n",
    ];
    for run in edited {
        world.edit(&[(typescript, Some(run))]);
        assert_eq!(
            calls(world.head()).map(|(dispatch, _)| dispatch),
            ["Unknown", "Direct"]
        );
        write(&world.root, "src/later.ts", &run.replace("run", "later"));
        world.publish_native();
        assert_eq!(followed("fromJs"), 0);
        world
            .store
            .catch_up_semantic_for_tests(&world.cancel)
            .unwrap();
    }
    let full = world.import(&world.full()).unwrap();
    assert_eq!(calls(full), fresh(["Direct", "Direct"]));
}

/// #2005, #2059: a use of `run` by another name in a JavaScript file proves nothing if only the
/// base of a delta that inherits the file has `twin.js`. A use in TypeScript stays proved.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_javascript_use_past_a_twin_that_only_the_base_has_proves_nothing() {
    let files = [
        ("src/js.js", "function fromJs(other){ other(); }\n"),
        ("src/ts.ts", "function fromTs(other){ other(); }\n"),
        ("src/twin.js", "function twin(){ }\n"),
        ("src/twin.ts", "function run(){ }\n"),
    ];
    // As the type checker resolves an import's other name.
    let docs = files.map(|(path, text)| match text.find("other();") {
        Some(at) => {
            let (at, end) = (at as i32, at as i32 + 5);
            DocSpec::new(path).occurrence(&[0, at, end], &[0, at, end + 2], "pkg run.", 0)
        }
        None => doc_spec(path, text),
    });
    // The delta inherits `js.js`, or it has it anew. A session's daemon can still write after the
    // session, so each session has its own world and nothing else writes to it.
    let imported = |anew: bool| {
        let world = world_with(&files, "typescript", true);
        let run = |docs: &[DocSpec], delta: Option<BTreeSet<String>>| {
            let artifact = world.artifact_of(docs);
            let run = world.run_artifact(TrustProfile::Restricted, artifact, delta, Some(SETTINGS));
            world.import(&run).unwrap();
        };
        run(&docs, None);
        world.edit(&[("src/twin.js", None)]);
        if anew {
            run(&docs[..1], Some(BTreeSet::from(["src/js.js".to_owned()])));
        } else {
            world.import(&world.delta(&[])).unwrap();
        }
        world
    };
    for (session, anew, js) in [(2059, false, "pointsHere"), (2060, true, "boundHere")] {
        let world = imported(anew);
        let mut mcp = McpSession::start_at(&world.root, world._state.path(), session, false);
        let arguments = explored("src/twin.ts::run", "callers", serde_json::json!({}));
        let answer = mcp.success("trellis_explore", arguments);
        let rows = answer["data"]["sections"][0]["rows"].as_array().unwrap();
        let uses: Vec<_> = rows
            .iter()
            .filter(|row| row["type"] == "use")
            .map(|row| {
                let row = &row["row"];
                [&row["document"]["path"], &row["bindingMatch"]].map(|text| text.as_str().unwrap())
            })
            .collect();
        assert_eq!(
            uses,
            [["src/js.js", js], ["src/ts.ts", "boundHere"]],
            "{answer:#}"
        );
        mcp.finish();
        // #2088: either way the selected run has the use, so an edit of its file leaves it out.
        let world = imported(anew);
        world.edit(&[(
            "src/js.js",
            Some("function fromJs(other){ return other(); }\n"),
        )]);
        let mut mcp = McpSession::start_at(&world.root, world._state.path(), session + 10, false);
        let only = serde_json::json!({"paths":["src/js.js"]});
        let arguments = explored("src/twin.ts::run", "callers", only);
        let answer = mcp.success("trellis_explore", arguments);
        assert_eq!(answer["data"]["sections"][0]["rows"], serde_json::json!([]));
        let warnings = answer["warnings"].as_array().unwrap();
        let stale = |warning: &serde_json::Value| warning["code"] == "staleEvidence";
        assert!(warnings.iter().any(stale), "{answer:#}");
        mcp.finish();
    }
}

/// #2088: after an edit of the only file with uses, a call that the callers by name list isn't left
/// out. Forms that they don't list are, although they have the function's own name too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_calls_that_are_listed_by_name_are_not_left_out() {
    let forms = [
        ("called", "called()", false),
        ("grouped", "(grouped)()", true),
        ("tagged", "tagged`x`", false),
        ("bound", "bound.call(1)", true),
        // A constructor's callers by its class's name are the `new` calls (#2006).
        ("Created", "new Created()", false),
        ("Plain", "Plain()", true),
    ];
    let is_class = |name: &str| name.starts_with(char::is_uppercase);
    let files = forms.map(|(name, form, _)| {
        let defined = if is_class(name) {
            format!("class {name} {{ constructor(){{ }} }}")
        } else {
            format!("function {name}(){{ }}")
        };
        let text = format!("{defined}\nfunction user(){{ {form}; }}\n");
        (format!("src/{name}.js"), text)
    });
    let texts: Vec<_> = files
        .iter()
        .map(|(path, text)| (&**path, &**text))
        .collect();
    let docs: Vec<_> = texts
        .iter()
        .zip(forms)
        .map(|((path, text), (name, ..))| {
            let (defined, used) = text.split_once('\n').unwrap();
            let place = |line, text: &str, name: &str| {
                let at = text.find(name).unwrap() as i32;
                [line, at, at + name.len() as i32]
            };
            let (own, kind) = if is_class(name) {
                ("constructor", 26)
            } else {
                (name, 17)
            };
            let symbol = format!("pkg {name}.");
            DocSpec::new(path)
                .occurrence(&place(0, defined, own), &[], &symbol, 1)
                .symbol(&symbol, kind, &[])
                .occurrence(&place(1, used, name), &[], &symbol, 0)
        })
        .collect();
    // As above, each session has its own world.
    let imported = || {
        let world = world_with(&texts, "javascript", true);
        let artifact = world.artifact_of(&docs);
        let run = world.run_artifact(TrustProfile::Restricted, artifact, None, Some(SETTINGS));
        world.import(&run).unwrap();
        world
    };
    let ask = |world: &World, session| {
        let mut mcp = McpSession::start_at(&world.root, world._state.path(), session, false);
        let answers = forms.map(|(name, ..)| {
            let only = serde_json::json!({"paths":[format!("src/{name}.js")]});
            let own = if is_class(name) { "::constructor" } else { "" };
            let target = format!("src/{name}.js::{name}{own}");
            let arguments = explored(target, "callers", only);
            mcp.success("trellis_explore", arguments)
        });
        mcp.finish();
        answers
    };
    let kinds = |answer: &serde_json::Value| {
        let rows = answer["data"]["sections"][0]["rows"].as_array().unwrap();
        let kinds = rows
            .iter()
            .map(|row| row["type"].as_str().unwrap().to_owned());
        kinds.collect::<Vec<_>>()
    };
    for ((name, _, unlisted), answer) in forms.iter().zip(ask(&imported(), 2088)) {
        let kind = if *unlisted { "use" } else { "incoming_call" };
        assert_eq!(kinds(&answer), [kind], "{name}: {answer:#}");
    }
    let edited = texts
        .iter()
        .map(|(path, text)| (*path, format!("{text}// edited\n")));
    let edited: Vec<_> = edited.collect();
    let edits: Vec<_> = edited
        .iter()
        .map(|(path, text)| (*path, Some(&**text)))
        .collect();
    let world = imported();
    world.edit(&edits);
    for ((name, _, unlisted), answer) in forms.iter().zip(ask(&world, 2089)) {
        let kept: &[&str] = if *unlisted { &[] } else { &["incoming_call"] };
        assert_eq!(kinds(&answer), kept, "{name}: {answer:#}");
        let warnings = answer["warnings"].as_array().unwrap();
        let stale = warnings
            .iter()
            .any(|warning| warning["code"] == "staleEvidence");
        assert_eq!(stale, *unlisted, "{name}: {answer:#}");
    }
}

/// #2005: a base whose source list lost a file can't show that a JavaScript twin was absent. A
/// new delta on it is refused, and catching up on the selected one makes the evidence
/// unavailable, rather than reusing the stored `direct`. A full run gives it back.
#[test]
fn a_delta_whose_base_list_is_incomplete_proves_nothing() {
    let world = world_of(
        &[
            ("src/js.js", "function fromJs(){ run(); }\n"),
            ("src/other.js", "function other(){ }\n"),
            ("src/target.ts", "function run(){ }\n"),
            ("src/ts.ts", "function fromTs(){ run(); }\n"),
        ],
        "typescript",
    );
    world.import(&world.full()).unwrap();
    let other = |text: &str| world.edit(&[("src/other.js", Some(text))]);
    other("function other(){ return 1; }\n");
    let direct = |pin: IndexPin| {
        let semantic = world.store.semantic_at(pin).unwrap();
        let calls = semantic.call_bindings.iter();
        calls
            .filter(|call| format!("{:?}", call.dispatch) == "Direct")
            .count()
    };
    let delta = world.import(&world.delta(&["src/other.js"])).unwrap();
    assert_eq!(direct(delta), 2);
    other("function other(){ return 2; }\n");
    // The list is stored twice: a new delta reads the revision's inventory, and catching up
    // reads its rows.
    let db = Connection::open(world.index_db()).unwrap();
    let base = "(SELECT base_captured_pin FROM semantic_revision_raw_selections \
                WHERE base_captured_pin IS NOT NULL)";
    let whole: String = db
        .query_row(
            &format!("SELECT source_inventory FROM native_revisions WHERE id IN {base}"),
            [],
            |row| row.get(0),
        )
        .unwrap();
    // The import made a second revision with the same sources, and admission may read either.
    let store_inventory = |from: &str, to: &str| {
        let sql = "UPDATE native_revisions SET source_inventory=?2 WHERE source_inventory=?1";
        assert!(db.execute(sql, [from, to]).unwrap() >= 1);
    };
    let mut documents: Vec<serde_json::Value> = serde_json::from_str(&whole).unwrap();
    documents.retain(|document| !document.to_string().contains("src/other.js"));
    assert_eq!(documents.len(), 3);
    let short = serde_json::to_string(&documents).unwrap();
    store_inventory(&whole, &short);
    assert_delta_base(world.import(&world.delta(&["src/other.js"])));
    store_inventory(&short, &whole);
    let removed = db
        .execute(
            &format!(
                "DELETE FROM revision_documents WHERE path='src/other.js' AND revision_id IN {base}"
            ),
            [],
        )
        .unwrap();
    assert_eq!(removed, 1);
    for text in [
        "function other(){ return 3; }\n",
        "function other(){ return 4; }\n",
    ] {
        other(text);
        assert_eq!(direct(world.head()), 0);
        let semantic = world.store.semantic_at(world.head()).unwrap();
        for path in ["src/js.js", "src/other.js", "src/target.ts", "src/ts.ts"] {
            let row = semantic
                .coverage
                .iter()
                .find(|row| row.document_path == path && row.requested)
                .unwrap();
            assert_eq!(row.state, CoverageState::Failed, "{row:?}");
            let reason = row.diagnostic.as_deref().unwrap();
            assert!(
                reason.starts_with("selected raw capture unavailable")
                    && reason.contains("delta base source manifest hash"),
                "{reason}"
            );
        }
        // Nothing tries again until the source changes.
        let settled = world.head();
        assert!(!world.store.semantic_catch_up_pending_for_tests().unwrap());
        world
            .store
            .catch_up_semantic_for_tests(&world.cancel)
            .unwrap();
        assert_eq!(world.head(), settled);
    }
    let full = world.import(&world.full()).unwrap();
    assert_eq!(direct(full), 2);
}

/// #2005: a part that the parser can't read makes a declaration unproved if it reaches out of
/// it, but not from within its body.
#[test]
fn an_unreadable_part_of_a_body_leaves_the_call_proved() {
    let world = world_of(
        &[
            ("src/js.js", "function fromJs(){ cut(); }\n"),
            (
                "src/cut.ts",
                "declare const a: string;\nfunction cut(){ const b = @@; }\n",
            ),
        ],
        "typescript",
    );
    let pin = world.import(&world.full()).unwrap();
    let semantic = world.store.semantic_at(pin).unwrap();
    let [call] = &semantic.call_bindings[..] else {
        panic!("one call: {:?}", semantic.call_bindings);
    };
    assert_eq!(format!("{:?}", call.dispatch), "Direct", "{call:?}");
}

/// #1817: an undefined Rust name is external only while its package has no crate root in the
/// artifact, so a delta that adds or removes the root copies no document. An edit that keeps
/// the root still copies them.
#[test]
fn a_delta_that_adds_or_removes_a_crate_root_settles_the_documents_that_name_its_package() {
    let world = world_of(
        &[
            ("src/lib.rs", "pub mod sub;\n"),
            ("src/sub.rs", "pub fn f() { m::made(); }\n"),
        ],
        "rust",
    );
    let artifact = |root: bool, reemitted: bool| {
        let symbol = |name: &str| format!("rust-analyzer cargo p 0.1.0 {name}");
        // The root's symbol information is there throughout: only its definition declares it.
        let mut lib = DocSpec::new("src/lib.rs")
            .symbol(&symbol("crate/"), 29, &[])
            .occurrence(&[0, 8, 11], &[], &symbol("sub/"), 0);
        if root {
            lib = lib.occurrence(&[0, 0, 1, 0], &[], &symbol("crate/"), 1);
        }
        let mut docs = vec![lib];
        if !reemitted {
            docs.push(
                DocSpec::new("src/sub.rs")
                    .symbol(&symbol("sub/"), 29, &[])
                    .occurrence(&[0, 0, 1, 0], &[], &symbol("sub/"), 1)
                    .occurrence(&[0, 16, 20], &[], &symbol("m/made()."), 0),
            );
        }
        world.artifact_of(&docs)
    };
    let run = |bytes: Vec<u8>, delta: Option<BTreeSet<String>>| {
        world.run_artifact(TrustProfile::Restricted, bytes, delta, Some(SETTINGS))
    };
    let resolution = |pin: IndexPin| {
        let semantic = world.store.semantic_at(pin).unwrap();
        let [call] = &semantic.call_bindings[..] else {
            panic!("one call: {:?}", semantic.call_bindings);
        };
        format!("{:?}", call.resolution)
    };
    let base = world.import(&run(artifact(false, false), None)).unwrap();
    assert_eq!(resolution(base), "External");
    let mut text = "pub mod sub;\n".to_owned();
    let steps = [
        (true, "Unresolved", false),
        (true, "Unresolved", true),
        (false, "External", false),
    ];
    for (root, expected, copied) in steps {
        text.push_str("// edited\n");
        world.edit(&[("src/lib.rs", Some(&text))]);
        let reemitted = Some(BTreeSet::from(["src/lib.rs".to_owned()]));
        let _ = testing::take_settled_documents();
        let delta = world.import(&run(artifact(root, true), reemitted)).unwrap();
        let sub = ("rust".to_owned(), "src/sub.rs".to_owned());
        let work = testing::take_settled_documents();
        assert_eq!(work.copied.contains(&sub), copied, "root {root}: {work:?}");
        assert_eq!(resolution(delta), expected, "root {root}");
        let full = world.import(&run(artifact(root, false), None)).unwrap();
        testing::delta_equals_full((&world.store, delta), (&world.store, full), STUB).unwrap();
    }
}

/// #1817: a derived item, which nothing defines, is external only while its type is declared in
/// the same module. An inherited document that names one is settled again when the type's
/// document is re-emitted.
#[test]
fn a_delta_that_changes_whether_a_type_is_declared_settles_the_documents_that_use_its_derives() {
    const T: &str = "#[derive(Clone)]\npub struct T;\n";
    const U: &str = "#[derive(Clone)]\npub struct U;\n";
    let world = world_of(
        &[
            ("src/lib.rs", "pub fn f(t: &m::T) { t.clone(); }\n"),
            ("src/m.rs", T),
        ],
        "rust",
    );
    let artifact = |module: &str, item: &str, m: &str, reemitted: bool| {
        let symbol = |name: &str| format!("rust-analyzer cargo p 0.1.0 {name}");
        let lines = m.lines().count() as i32;
        let item = symbol(&format!("{module}{item}"));
        let mut docs = vec![
            DocSpec::new("src/m.rs")
                .symbol(&symbol(module), 29, &[])
                .occurrence(&[0, 0, lines, 0], &[], &symbol(module), 1)
                .symbol(&item, 49, &[])
                .occurrence(&[1, 11, 12], &[], &item, 1),
        ];
        if !reemitted {
            let clone = symbol("m/impl#[T][Clone]clone().");
            docs.push(
                DocSpec::new("src/lib.rs")
                    .symbol(&symbol("crate/"), 29, &[])
                    .occurrence(&[0, 0, 1, 0], &[], &symbol("crate/"), 1)
                    .occurrence(&[0, 23, 28], &[], &clone, 0),
            );
        }
        world.artifact_of(&docs)
    };
    let run = |bytes: Vec<u8>, delta: Option<BTreeSet<String>>| {
        world.run_artifact(TrustProfile::Restricted, bytes, delta, Some(SETTINGS))
    };
    let resolution = |pin: IndexPin| {
        let semantic = world.store.semantic_at(pin).unwrap();
        let [call] = &semantic.call_bindings[..] else {
            panic!("one call: {:?}", semantic.call_bindings);
        };
        format!("{:?}", call.resolution)
    };
    let base = world
        .import(&run(artifact("m/", "T#", T, false), None))
        .unwrap();
    assert_eq!(resolution(base), "External");
    // The type moves to another module, comes back, and is renamed.
    let steps = [
        ("a/m/", "T#", T, "Unresolved"),
        ("m/", "T#", T, "External"),
        ("m/", "U#", U, "Unresolved"),
    ];
    for (edit, (module, item, text, expected)) in steps.into_iter().enumerate() {
        let text = format!("{text}// edit {edit}\n");
        world.edit(&[("src/m.rs", Some(&text))]);
        let reemitted = Some(BTreeSet::from(["src/m.rs".to_owned()]));
        let delta = world
            .import(&run(artifact(module, item, &text, true), reemitted))
            .unwrap();
        assert_eq!(resolution(delta), expected, "{module}{item}");
        let full = world
            .import(&run(artifact(module, item, &text, false), None))
            .unwrap();
        testing::delta_equals_full((&world.store, delta), (&world.store, full), STUB).unwrap();
    }
}

/// After a later edit, S re-joins a selected delta over its effective batch (FULL): the
/// selection keeps the delta and its base, every proof still names its own capture, and the
/// evidence of documents unchanged since N is `possiblyStale` against the later revision.
#[test]
fn semantic_catch_up_rejoins_a_delta_over_its_effective_batch() {
    let (world, _, _) = based(&[("src/b.js", Some(B_EDITED))]);
    world.import(&world.delta(&["src/b.js"])).unwrap();
    world.edit(&[("src/c.js", Some("function gamma(){ beta(); }\n"))]);
    let head = world.head();
    let selected = world
        .store
        .selected_batch_for_tests(head, STUB)
        .unwrap()
        .unwrap();
    assert!(selected.base.is_some());
    assert_eq!(selected.deltas_on_base, 1);
    testing::check_own_captures(&world.store, head, STUB).unwrap();
    let snapshot = world.store.semantic_at(head).unwrap();
    for path in ["src/a.js", "src/b.js"] {
        let proof = snapshot
            .provenance
            .iter()
            .find(|p| p.producer_id == STUB && p.document.path == path)
            .unwrap_or_else(|| panic!("{path} has evidence"));
        assert_eq!(proof.freshness, Freshness::PossiblyStale, "{proof:?}");
    }
}

// ---------------------------------------------------------------------------------------------
// Admission rules and failure codes.
// ---------------------------------------------------------------------------------------------

/// Rule 1: a base the index does not hold, or one that is itself a delta, is refused.
#[test]
fn a_delta_names_a_stored_full_base() {
    let (world, _, _) = based(&[("src/b.js", Some(B_EDITED))]);
    let delta = world.delta(&["src/b.js"]);
    let (descriptor, sha) = edit_descriptor(&delta.descriptor, |value| {
        value["delta"]["baseDescriptorSha256"] = "f".repeat(64).into();
    });
    assert_delta_base(world.import(&Run {
        descriptor,
        sha,
        ..delta
    }));
    // A delta naming a delta.
    let first = world.delta(&["src/b.js"]);
    let first_sha = first.sha.clone();
    let first_revision = descriptor_of(&first.descriptor).source_revision;
    world.import(&first).unwrap();
    let second = world.delta(&["src/b.js"]);
    let (descriptor, sha) = edit_descriptor(&second.descriptor, |value| {
        value["delta"]["baseDescriptorSha256"] = first_sha.clone().into();
        value["delta"]["baseSourceRevision"] = first_revision.clone().into();
    });
    assert_delta_base(world.import(&Run {
        descriptor,
        sha,
        ..second
    }));
}

/// Rule 1 and the strict basis: a base that is no longer the base of the producer's selection
/// is `stale_basis: base batch changed`, at admission and again when the admitted delta
/// publishes.
#[test]
fn a_replaced_base_is_stale() {
    let (world, _, _) = based(&[("src/b.js", Some(B_EDITED))]);
    let early = world.delta(&["src/b.js"]);
    let staged = world.stage(&early).unwrap();
    let late = world.delta(&["src/b.js"]);
    world.import(&world.full()).unwrap();
    let text = error_text(world.publish_admitted(staged).unwrap_err());
    assert!(text.contains("stale_basis: base batch changed"), "{text}");
    let text = error_text(world.import(&late).unwrap_err());
    assert!(text.contains("stale_basis: base batch changed"), "{text}");
}

/// Rule 2: the trust profile and the producer settings must equal the base's; an unreadable
/// settings record refuses.
#[test]
fn a_delta_keeps_its_base_trust_and_settings() {
    let (world, _, _) = based(&[("src/b.js", Some(B_EDITED))]);
    let reemitted = || Some(BTreeSet::from(["src/b.js".to_owned()]));
    let emitted = ["src/b.js".to_owned()];
    let trusted = world.run(TrustProfile::Trusted, &emitted, reemitted(), Some(SETTINGS));
    assert_delta_base(world.import(&trusted));
    let other = world.run(
        TrustProfile::Restricted,
        &emitted,
        reemitted(),
        Some(&"1".repeat(64)),
    );
    assert_delta_base(world.import(&other));
    let unrecorded = world.run(TrustProfile::Restricted, &emitted, reemitted(), None);
    assert_delta_base(world.import(&unrecorded));
    world.import(&world.delta(&["src/b.js"])).unwrap();
}

/// Rule 2: the runtime the generation records must equal the base's.
#[test]
fn a_delta_keeps_its_base_runtime() {
    let (world, _, _) = based(&[("src/b.js", Some(B_EDITED))]);
    let delta = world.delta(&["src/b.js"]);
    let (descriptor, sha) = edit_descriptor(&delta.descriptor, |value| {
        value["generation"]["runtime"] =
            serde_json::json!([{"name": "trellis-driver", "sha256": "a".repeat(64)}]);
    });
    assert_delta_base(world.import(&Run {
        descriptor,
        sha,
        ..delta
    }));
}

/// Rule 3: config captured at C and N must be equal; deltas resume only after a full run.
#[test]
fn a_config_change_needs_a_full_run() {
    let (world, _, _) = based(&[("package.json", Some("{\"name\":\"x\"}\n"))]);
    assert_delta_base(world.import(&world.delta(&[])));
    world.import(&world.full()).unwrap();
    world.edit(&[("src/b.js", Some(B_EDITED))]);
    world.import(&world.delta(&["src/b.js"])).unwrap();
}

/// Rule 4: an inherited document must be unchanged since C, and must have a base disposition.
#[test]
fn inherited_documents_are_unchanged_base_documents() {
    let (world, _, _) = based(&[("src/b.js", Some(B_EDITED))]);
    // b.js changed but is not re-emitted.
    assert_delta_base(world.import(&world.delta(&[])));
    let (world, _, _) = based(&[("src/d.js", Some("function delta(){ }\n"))]);
    // d.js is new: it has no base disposition to inherit.
    assert_delta_base(world.import(&world.delta(&[])));
    world.import(&world.delta(&["src/d.js"])).unwrap();
}

/// Only a qualified pin's Trellis run may be a delta: an external batch with the key is
/// refused.
#[test]
fn an_external_batch_is_never_a_delta() {
    let (world, base, _) = based(&[("src/b.js", Some(B_EDITED))]);
    let base_descriptor = descriptor_of(&base.descriptor);
    let mut fixture =
        crate::semantic_batch_support::BatchFixture::from_published(&world.index_db(), &world.root)
            .synthetic();
    let docs = fixture.paths("javascript");
    fixture.artifact("javascript", docs);
    let (descriptor, _) = fixture.write(&world.root.join(".trellis-semantic-batch"));
    let (descriptor, sha) = edit_descriptor(&descriptor, |value| {
        value["delta"] = serde_json::json!({
            "baseDescriptorSha256": base.sha,
            "baseSourceRevision": base_descriptor.source_revision,
        });
    });
    let input = StageInput::external(&world.root).unwrap();
    let result = stage_batch(
        &world.store,
        &input,
        StageOwner {
            request_id: "request-2",
            incarnation: "claim-1",
        },
        &descriptor,
        &sha,
        &BatchLimits::PRODUCTION,
        &mut BatchCounters::default(),
        &world.cancel,
    );
    assert_delta_base(result.map(|_| ()));
}

// ---------------------------------------------------------------------------------------------
// Reconciliation, retention and GC.
// ---------------------------------------------------------------------------------------------

/// The selection counts the deltas published on its base; at 50 a full run is due, and a full
/// import starts the count again. A full selection is never due for reconciliation.
#[test]
fn fifty_deltas_on_a_base_make_a_full_run_due() {
    let (world, _, _) = based(&[("src/b.js", Some(B_EDITED))]);
    let due = |world: &World| {
        let head = world
            .store
            .auto_run_due(&[(STUB, &["javascript"][..])])
            .unwrap();
        head.deltas.get(STUB).cloned()
    };
    assert_eq!(due(&world), None);
    for count in 1..=trellis::store::RECONCILE_DELTAS {
        // Each delta captures a new revision: equal artifact bytes at one capture are one
        // capture, whichever batch names them.
        world.edit(&[(
            "src/b.js",
            Some(&format!("function beta(){{ return {count}; }}\n")),
        )]);
        let pin = world.import(&world.delta(&["src/b.js"])).unwrap();
        let selected = world
            .store
            .selected_batch_for_tests(pin, STUB)
            .unwrap()
            .unwrap();
        assert_eq!(selected.deltas_on_base, count);
        let mut reconcile = due(&world).unwrap();
        assert_eq!(reconcile.deltas_on_base, count);
        // A base that just ended: only the count decides.
        reconcile.base_finished_at_ms = Some(1_000);
        assert_eq!(
            reconcile.full_due(1_000),
            count >= trellis::store::RECONCILE_DELTAS,
            "after {count} deltas"
        );
    }
    world.import(&world.full()).unwrap();
    assert_eq!(due(&world), None);
}

/// While a delta is selected, GC keeps both raw batches and C. Once later full imports
/// replace them and their revisions are released, both are collected.
#[test]
fn gc_keeps_a_selected_delta_and_its_base() {
    let (world, base, _) = based(&[("src/b.js", Some(B_EDITED))]);
    let base_descriptor = descriptor_of(&base.descriptor);
    let pin = world.import(&world.delta(&["src/b.js"])).unwrap();
    let selected = world
        .store
        .selected_batch_for_tests(pin, STUB)
        .unwrap()
        .unwrap();
    let pair = BTreeSet::from([selected.batch_id, selected.base_batch_id.unwrap()]);
    let release = |clock: i64| {
        world
            .store
            .set_retention_clock_for_tests(clock, (clock - 1_000) as u64);
        let leader = world.store.publication_for_tests().unwrap();
        world.store.maintain_revisions(&leader).unwrap();
    };
    release(1_000_000);
    assert!(
        world
            .store
            .raw_batch_ids_for_tests()
            .unwrap()
            .is_superset(&pair)
    );
    world
        .store
        .retained_native_pin_for(
            &base_descriptor.source_revision,
            &base_descriptor.source_set.id,
        )
        .unwrap();
    // A full import replaces the selection; the next capture's full import releases the
    // revision it was captured at, which selected the delta.
    world.import(&world.full()).unwrap();
    world.edit(&[("src/c.js", Some("function gamma(){ return 2; }\n"))]);
    world.import(&world.full()).unwrap();
    release(2_000_000);
    let held = world.store.raw_batch_ids_for_tests().unwrap();
    assert!(held.is_disjoint(&pair), "{held:?} still holds {pair:?}");
}

fn descriptor_of(path: &Path) -> trellis::batch_descriptor::Descriptor {
    trellis::batch_descriptor::Descriptor::parse(&fs::read(path).unwrap()).unwrap()
}

// ---------------------------------------------------------------------------------------------
// Recoverable inputs and the per-side artifact check.
// ---------------------------------------------------------------------------------------------

/// Drops the retained document accelerator row of `path` in raw batch `batch`: the input a
/// FULL re-admission recovers from the proof inventory and verifies by decoding the original
/// (as `missing_admitted_document_key_uses_same_transaction_full_fallback` does for a full
/// batch).
fn drop_accelerator(world: &World, batch: i64, path: &str) {
    let removed = world
        .store
        .with_index_sql_for_tests(|db| {
            Ok(db.execute(
                "DELETE FROM semantic_raw_documents WHERE path=?2 AND capture_id IN \
                 (SELECT capture_id FROM semantic_raw_captures WHERE batch_id=?1)",
                rusqlite::params![batch, path],
            )?)
        })
        .unwrap();
    assert_eq!(removed, 1);
}

/// An inherited base document whose accelerator row is missing keeps its recoverable base
/// assignment: the delta is admitted and equals a full import.
#[test]
fn admission_recovers_a_missing_base_accelerator() {
    let world = world();
    let base_pin = world.import(&world.full()).unwrap();
    let base = world
        .store
        .selected_batch_for_tests(base_pin, STUB)
        .unwrap()
        .unwrap();
    drop_accelerator(&world, base.batch_id, "src/a.js");
    world.edit(&[("src/b.js", Some(B_EDITED))]);
    let delta = world.import(&world.delta(&["src/b.js"])).unwrap();
    let full = world.import(&world.full()).unwrap();
    testing::delta_equals_full((&world.store, delta), (&world.store, full), STUB).unwrap();
}

/// S over a selected delta whose base lost an inherited document's accelerator recovers it as
/// FULL does for a full batch: the document's evidence stays complete.
#[test]
fn semantic_catch_up_recovers_a_missing_base_accelerator() {
    let world = world_with_delta_missing_accelerator();
    world.edit(&[("src/c.js", Some("function gamma(){ beta(); }\n"))]);
    let head = world.head();
    let selected = world
        .store
        .selected_batch_for_tests(head, STUB)
        .unwrap()
        .unwrap();
    assert!(selected.base.is_some(), "S keeps the delta selection");
    let snapshot = world.store.semantic_at(head).unwrap();
    let a = snapshot
        .coverage
        .iter()
        .find(|row| row.producer_id == STUB && row.document_path == "src/a.js")
        .unwrap();
    assert_eq!(a.state, CoverageState::Complete, "{a:?}");
    testing::check_own_captures(&world.store, head, STUB).unwrap();
}

/// A world whose selection is a delta, and whose base batch has lost a.js's accelerator.
fn world_with_delta_missing_accelerator() -> World {
    let (world, _, base_pin) = based(&[("src/b.js", Some(B_EDITED))]);
    world.import(&world.delta(&["src/b.js"])).unwrap();
    let base = world
        .store
        .selected_batch_for_tests(base_pin, STUB)
        .unwrap()
        .unwrap();
    drop_accelerator(&world, base.batch_id, "src/a.js");
    world
}

/// The per-side check compares each document's proof with the artifact its own coverage
/// assigned, not merely an artifact of the same batch: with two artifacts, attributing a
/// document to the other one is rejected.
#[test]
fn the_comparator_checks_each_documents_own_artifact() {
    let world = world();
    let mut fixture =
        crate::semantic_batch_support::BatchFixture::from_published(&world.index_db(), &world.root)
            .synthetic();
    let spec = |path: &str| doc_spec(path, &fs::read_to_string(world.root.join(path)).unwrap());
    fixture.artifact("javascript", vec![spec("src/a.js"), spec("src/b.js")]);
    fixture.artifact(
        "javascript",
        vec![spec("src/c.js"), spec("src/k.js"), spec("src/u.js")],
    );
    let (descriptor, sha) = fixture.write(&world.root.join(".trellis-semantic-batch"));
    let input = StageInput::external(&world.root).unwrap();
    let admitted = stage_batch(
        &world.store,
        &input,
        StageOwner {
            request_id: "request-external",
            incarnation: "claim-1",
        },
        &descriptor,
        &sha,
        &BatchLimits::PRODUCTION,
        &mut BatchCounters::default(),
        &world.cancel,
    )
    .unwrap();
    let pin = world.publish_admitted(admitted).unwrap();
    let snapshot = world.store.semantic_at(pin).unwrap();
    let selected = world
        .store
        .selected_batch_for_tests(pin, STUB)
        .unwrap()
        .unwrap();
    assert_eq!(selected.descriptor.artifacts.len(), 2);
    testing::check_side(&snapshot, STUB, &selected).unwrap();
    let mut wrong = selected.clone();
    let key = ("javascript".to_owned(), "src/a.js".to_owned());
    let other = selected
        .descriptor
        .artifacts
        .iter()
        .map(|artifact| artifact.sha256.clone())
        .find(|hash| Some(hash) != selected.assignments.get(&key))
        .unwrap();
    wrong.assignments.insert(key, other);
    let error = testing::check_side(&snapshot, STUB, &wrong).unwrap_err();
    assert!(
        format!("{error:#}").contains("another capture or artifact"),
        "{error:#}"
    );
}

/// Rewrites a full run's batch as two artifacts: `second` moves to artifact 1, the rest stay
/// in artifact 0, and coverage assigns each document its artifact.
fn split(world: &World, run: Run, second: &[&str]) -> Run {
    let all = world.sources();
    let first: Vec<String> = all
        .iter()
        .filter(|path| !second.contains(&path.as_str()))
        .cloned()
        .collect();
    let second: Vec<String> = second.iter().map(|path| (*path).to_owned()).collect();
    let (zero, one) = (world.artifact(&first), world.artifact(&second));
    fs::write(run.dir.join(batch::ARTIFACT_PATH), &zero).unwrap();
    fs::write(run.dir.join("out/second.scip"), &one).unwrap();
    edit_descriptor(&run.descriptor, |value| {
        let artifacts = value["artifacts"].as_array_mut().unwrap();
        artifacts[0]["byteLength"] = zero.len().into();
        artifacts[0]["sha256"] = sha256(&zero).into();
        let mut entry = artifacts[0].clone();
        entry["ordinal"] = 1.into();
        entry["relativePath"] = "out/second.scip".into();
        entry["byteLength"] = one.len().into();
        entry["sha256"] = sha256(&one).into();
        artifacts.push(entry);
        value["totals"]["artifactBytes"] = (zero.len() + one.len()).into();
    });
    let descriptor: serde_json::Value =
        serde_json::from_slice(&fs::read(&run.descriptor).unwrap()).unwrap();
    let coverage = descriptor["pages"]
        .as_array()
        .unwrap()
        .iter()
        .position(|page| page["kind"] == "coverage")
        .unwrap();
    let (descriptor, sha) = edit_page(&run.descriptor, coverage, &run.dir, |page| {
        for row in page["rows"].as_array_mut().unwrap() {
            if second
                .iter()
                .any(|path| row["relativePath"] == path.as_str())
            {
                row["artifact"] = 1.into();
            }
        }
    });
    Run {
        descriptor,
        sha,
        ..run
    }
}

/// A covered inherited document whose accelerator row is lost in the base's second artifact
/// of its language: admission and S recover it in artifact 1 from the base's proofs, and the
/// comparator resolves that same assignment, never the lowest artifact of the language.
#[test]
fn a_document_of_the_second_base_artifact_is_recovered_in_it() {
    let world = world();
    let run = world.full();
    let base_pin = world
        .import(&split(&world, run, &["src/c.js", "src/k.js"]))
        .unwrap();
    let base = world
        .store
        .selected_batch_for_tests(base_pin, STUB)
        .unwrap()
        .unwrap();
    assert_eq!(base.descriptor.artifacts.len(), 2);
    let second = base.descriptor.artifacts[1].sha256.clone();
    drop_accelerator(&world, base.batch_id, "src/c.js");
    world.edit(&[("src/b.js", Some(B_EDITED))]);
    let delta = world.import(&world.delta(&["src/b.js"])).unwrap();
    let selected = world
        .store
        .selected_batch_for_tests(delta, STUB)
        .unwrap()
        .unwrap();
    let key = ("javascript".to_owned(), "src/c.js".to_owned());
    assert_eq!(selected.base_assignments.get(&key), Some(&second));
    let snapshot = world.store.semantic_at(delta).unwrap();
    let c = snapshot
        .provenance
        .iter()
        .find(|p| p.producer_id == STUB && p.document.path == "src/c.js")
        .unwrap();
    assert_eq!(c.basis.as_ref().unwrap().artifact_hash, second);
    let full = world.import(&world.full()).unwrap();
    testing::delta_equals_full((&world.store, delta), (&world.store, full), STUB).unwrap();
    // A disposition the comparator cannot resolve fails closed.
    let mut unresolved = selected.clone();
    unresolved.base_assignments.remove(&key);
    let error = testing::check_side(&snapshot, STUB, &unresolved).unwrap_err();
    assert!(
        format!("{error:#}").contains("cannot be resolved"),
        "{error:#}"
    );
}

/// S over a delta whose base lost the accelerator of a document in its second artifact
/// recovers it there.
#[test]
fn semantic_catch_up_recovers_a_document_of_the_second_base_artifact() {
    let world = world();
    let run = world.full();
    let base_pin = world
        .import(&split(&world, run, &["src/c.js", "src/k.js"]))
        .unwrap();
    let base = world
        .store
        .selected_batch_for_tests(base_pin, STUB)
        .unwrap()
        .unwrap();
    world.edit(&[("src/b.js", Some(B_EDITED))]);
    world.import(&world.delta(&["src/b.js"])).unwrap();
    drop_accelerator(&world, base.batch_id, "src/c.js");
    world.edit(&[("src/a.js", Some("function alpha(){ beta(); gamma(); }\n"))]);
    let head = world.head();
    let snapshot = world.store.semantic_at(head).unwrap();
    let c = snapshot
        .coverage
        .iter()
        .find(|row| row.producer_id == STUB && row.document_path == "src/c.js")
        .unwrap();
    assert_eq!(c.state, CoverageState::Complete, "{c:?}");
    testing::check_own_captures(&world.store, head, STUB).unwrap();
}

/// scip-typescript's union-member occurrences (#1417 review): at `union.value`, a read through a
/// union of two object-literal types, it emits one occurrence per member declaration, in the
/// checker's type-creation order. A resident delta that re-emits the reader after the union's
/// arms swap orders them the other way from a full run at the same revision. These are the real
/// scip-typescript 0.4.0 outputs (full at C, the resident driver's delta at N, full at N; only
/// the metadata's project root and tool are cleared), imported as the stand-in's batches. Claims
/// are read in canonical order and a merged reference cites its claim by content (#1490), so the
/// delta's admitted evidence equals the full run's.
#[test]
fn union_member_occurrence_order_does_not_reach_admitted_evidence() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/resident-ts");
    let scip = |name: &str| fs::read(fixtures.join("union-order-scip").join(name)).unwrap();
    let world = world_of(
        &[
            (
                "src/a.js",
                include_str!("../fixtures/resident-ts/union-order/src/a.js"),
            ),
            (
                "src/b.js",
                include_str!("../fixtures/resident-ts/union-order/src/b.js"),
            ),
            (
                "src/c.js",
                include_str!("../fixtures/resident-ts/union-order/src/c.js"),
            ),
            (
                "src/z.js",
                include_str!("../fixtures/resident-ts/union-order/src/z.js"),
            ),
        ],
        "javascript",
    );
    let full = |world: &World, artifact: &str| {
        world
            .import(&world.run_artifact(
                TrustProfile::Restricted,
                scip(artifact),
                None,
                Some(SETTINGS),
            ))
            .unwrap()
    };
    full(&world, "full-c.scip");
    let swapped = include_str!("../fixtures/resident-ts/union-order/src/b.js")
        .replace("? left : right", "? right : left");
    world.edit(&[("src/b.js", Some(swapped.as_str()))]);
    let reemitted: BTreeSet<String> = ["src/b.js", "src/c.js"].map(str::to_owned).into();
    let delta = world
        .import(&world.run_artifact(
            TrustProfile::Restricted,
            scip("delta-n.scip"),
            Some(reemitted),
            Some(SETTINGS),
        ))
        .unwrap();
    let at_full = full(&world, "full-n.scip");
    // The raw artifacts order the two occurrences differently ...
    let occurrences = |name: &str| -> Vec<String> {
        use protobuf::Message;
        let index = scip::types::Index::parse_from_bytes(&scip(name)).unwrap();
        let document = index
            .documents
            .iter()
            .find(|d| d.relative_path == "src/c.js")
            .unwrap();
        document
            .occurrences
            .iter()
            .map(|o| o.symbol.clone())
            .filter(|symbol| symbol.contains("/value"))
            .collect()
    };
    let (delta_order, full_order) = (occurrences("delta-n.scip"), occurrences("full-n.scip"));
    assert_ne!(delta_order, full_order);
    let mut sorted = delta_order.clone();
    sorted.sort();
    let mut full_sorted = full_order.clone();
    full_sorted.sort();
    assert_eq!(sorted, full_sorted);
    // ... and the admitted evidence is the same.
    testing::delta_equals_full((&world.store, delta), (&world.store, at_full), STUB).unwrap();
}

/// A merged reference cites its claim by content (#1490): when two occurrences at one native
/// reference merge into one row, the row cites the claim with the smallest fact digest. The
/// same SCIP content imported from different artifacts (they differ only in their metadata, so
/// in their hashes and every captured proof ID) gives the same admitted references, provenance
/// digests included.
#[test]
fn a_merged_reference_cites_the_same_claim_from_every_artifact() {
    let world = world_of(
        &[
            ("src/a.js", "function alpha(){ }\n"),
            ("src/b.js", "function beta(){ }\n"),
            ("src/u.js", "function use(){ alpha(); }\n"),
        ],
        "javascript",
    );
    let fixture =
        crate::semantic_batch_support::BatchFixture::from_published(&world.index_db(), &world.root)
            .synthetic();
    let docs = [
        doc_spec("src/a.js", "function alpha(){ }\n"),
        doc_spec("src/b.js", "function beta(){ }\n"),
        // `alpha` at one range, read as two symbols: two claims, one native reference.
        DocSpec::new("src/u.js")
            .occurrence(&[0, 9, 12], &[], "pkg use.", 1)
            .symbol("pkg use.", 17, &[])
            .occurrence(&[0, 16, 21], &[0, 16, 23], "pkg alpha.", 0)
            .occurrence(&[0, 16, 21], &[0, 16, 23], "pkg beta.", 0),
    ];
    let content = fixture.scip_bytes("javascript", &docs);
    let references = |variant: u32| {
        let artifact = crate::semantic_batch_support::edit_scip(&content, |index| {
            let metadata = index.metadata.as_mut().unwrap();
            metadata.project_root = String::new();
            metadata
                .tool_info
                .as_mut()
                .unwrap()
                .arguments
                .push(format!("variant-{variant}"));
        });
        let pin = world
            .import(&world.run_artifact(TrustProfile::Restricted, artifact, None, Some(SETTINGS)))
            .unwrap();
        // A provenance ID names its capture, so each row names its cited raw proof by its
        // factDigest instead, as the #1416 comparison does.
        let snapshot = world.store.semantic_at(pin).unwrap();
        let mut rows: Vec<String> = snapshot
            .references
            .iter()
            .filter(|reference| reference.document.path == "src/u.js")
            .map(|reference| {
                let proof = snapshot
                    .provenance
                    .iter()
                    .find(|provenance| provenance.id == reference.provenance_id)
                    .and_then(|provenance| provenance.derived_from.as_ref())
                    .expect("a minted provenance");
                let mut row = reference.clone();
                row.provenance_id = proof.fact_digest.clone();
                serde_json::to_string(&row).unwrap()
            })
            .collect();
        rows.sort();
        rows
    };
    let first = references(0);
    let merged = first
        .iter()
        .find(|row| row.contains("\"ambiguous\""))
        .expect("the two claims merge into one ambiguous reference");
    assert!(
        merged.contains("\"path\":\"src/a.js\"") && merged.contains("\"path\":\"src/b.js\""),
        "{merged}"
    );
    // Eight artifacts: under a proof-ID rule the cited claim would follow each artifact's hash.
    for variant in 1..8 {
        assert_eq!(references(variant), first, "artifact variant {variant}");
    }
}
