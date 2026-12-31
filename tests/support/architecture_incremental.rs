//! Captured producer inputs for Architecture's published incremental builds.
#![allow(dead_code)]

use crate::semantic_batch_support::{BatchFixture, DocSpec};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::PathBuf,
    sync::{Arc, atomic::AtomicBool},
    time::Instant,
};
use trellis::{
    http::{
        ArchitectureAttempt, ArchitectureBuildPath, ArchitectureCoreHandle,
        ArchitectureExecutionBranch, DaemonState, FullReason,
    },
    indexer::{IndexOptions, index_workspace_bundle},
    model::IndexPin,
    producer::exec::{Hooks, Limits, Priority, ProducerSpec, spawn_producer},
    semantic_batch::{
        BatchCounters, BatchLimits, LookupBudget, StageInput, StageOwner, stage_batch,
    },
    semantic_import::{DestinationMutations, join_staged},
    store::Store,
};

pub const SOURCES: &[(&str, &str)] = &[
    (
        "Cargo.toml",
        "[package]\nname='fixture'\nversion='0.1.0'\nedition='2021'\n[dependencies]\nrenamed={package='vendor',version='1'}\n",
    ),
    ("src/main.rs", "fn main() { let _value = 1; }\n"),
    (
        "src/lib.rs",
        "pub mod target; pub mod caller; pub mod cargo;\n",
    ),
    ("src/target.rs", "\npub fn target() {}\n"),
    (
        "src/caller.rs",
        "pub fn caller() { crate::target::target(); }\n",
    ),
    ("src/cargo.rs", "pub fn cargo() { renamed::run(); }\n"),
    ("package.json", "{\"dependencies\":{\"shared\":\"1.0.0\"}}"),
    ("npm.js", "import shared from 'shared'; shared();\n"),
    ("a.ts", "export function alpha() { return 1; }\n"),
    ("b.ts", "export function beta() { return 2; }\n"),
];

/// A second caller of `target` that no producer artifact covers: its evidence carries no
/// revision-derived provenance, so a target-line change patches it (#1308).
pub const PLAIN_CALLER: &[(&str, &str)] = &[
    (
        "src/lib.rs",
        "pub mod target; pub mod caller; pub mod cargo; pub mod plain;\n",
    ),
    (
        "src/plain.rs",
        "pub fn plain() { crate::target::target(); }\n",
    ),
];

/// With [`PLAIN_CALLER`], a declaration in every Rust source, so a producer that covers every
/// file can define one in each (#1310).
pub const EVERY_FILE: &[(&str, &str)] = &[
    (
        "src/lib.rs",
        "pub mod target; pub mod caller; pub mod cargo; pub mod plain;\npub fn root() {}\n",
    ),
    (
        "src/plain.rs",
        "pub fn plain() { crate::target::target(); }\n",
    ),
];

pub struct CapturedArchitecture {
    pub temp: tempfile::TempDir,
    pub root: PathBuf,
    pub store: Store,
    pub owner: Arc<DaemonState>,
    pub cancel: Arc<AtomicBool>,
    serial: usize,
    workspace: Option<tempfile::TempDir>,
    /// A nonempty `[[rules]]` file with selected semantic evidence reads all of Read B.
    rules: bool,
    /// The Rust import defines a declaration in every Rust source, not only the target and
    /// its caller, so every Rust and TypeScript file carries producer evidence.
    every_file: bool,
}

pub enum Expected<'a> {
    Full(FullReason),
    Incremental {
        dirty: &'a [&'a str],
        patched: &'a [&'a str],
        native: &'a [&'a str],
        all_b: bool,
    },
}

impl CapturedArchitecture {
    pub fn new() -> Self {
        Self::new_with(&[])
    }

    /// [`SOURCES`], with `extra` files added or replacing a source of the same path.
    pub fn new_with(extra: &[(&str, &str)]) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("checkout");
        fs::create_dir(&root).unwrap();
        let mut sources: BTreeMap<&str, &str> = SOURCES.iter().copied().collect();
        sources.extend(extra.iter().copied());
        for (path, text) in sources {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let root = fs::canonicalize(root).unwrap();
        let store = trellis::testing::retry_admission(|| {
            Store::open_for_tests(&temp.path().join("state"), &root)
        });
        let owner = trellis::http::new(
            store.clone(),
            IndexOptions::new(root.clone()),
            "0123456789abcdef".repeat(4),
            "127.0.0.1:7331".parse().unwrap(),
        )
        .unwrap();
        Self {
            temp,
            root,
            store,
            owner,
            cancel: Arc::new(AtomicBool::new(false)),
            serial: 0,
            workspace: None,
            rules: extra
                .iter()
                .any(|(path, _)| *path == trellis::rules::RULES_PATH),
            every_file: false,
        }
    }

    pub fn published(state: tempfile::TempDir, workspace: tempfile::TempDir, store: Store) -> Self {
        let root = fs::canonicalize(workspace.path()).unwrap();
        let owner = trellis::http::new(
            store.clone(),
            IndexOptions::new(root.clone()),
            "0123456789abcdef".repeat(4),
            "127.0.0.1:7331".parse().unwrap(),
        )
        .unwrap();
        Self {
            temp: state,
            root,
            store,
            owner,
            cancel: Arc::new(AtomicBool::new(false)),
            serial: 0,
            workspace: Some(workspace),
            rules: false,
            every_file: false,
        }
    }

    pub fn producers() -> Self {
        Self::producers_with(&[])
    }

    /// Native publication, then a Rust and a TypeScript import, each a full build.
    pub fn producers_with(extra: &[(&str, &str)]) -> Self {
        Self::imported(Self::new_with(extra))
    }

    /// [`Self::producers_with`] over [`EVERY_FILE`], with a producer declaration in every Rust
    /// and TypeScript source (#1310).
    pub fn producers_everywhere() -> Self {
        let mut fixture = Self::new_with(EVERY_FILE);
        fixture.every_file = true;
        Self::imported(fixture)
    }

    fn imported(mut fixture: Self) -> Self {
        fixture.package_users();
        let pin = fixture.native();
        fixture.expect(pin, Expected::Full(FullReason::NoBase));
        let pin = fixture.import(true);
        fixture.expect(pin, Expected::Full(FullReason::ProducerSetChanged));
        let pin = fixture.import(false);
        fixture.expect(pin, Expected::Full(FullReason::ProducerSetChanged));
        fixture
    }

    pub fn stabilize(&self) -> ArchitectureCoreHandle {
        fs::write(
            self.root.join("src/main.rs"),
            "fn main() { let _value = 2; }\n",
        )
        .unwrap();
        self.native();
        let s = self.catch_up();
        self.expect(
            s,
            Expected::Incremental {
                dirty: &["src/main.rs"],
                patched: &[],
                native: &["src/main.rs"],
                all_b: self.rules,
            },
        )
        .1
    }

    /// The head's reading native revision, from the admitted Read A fingerprints: rejoined
    /// provenance IDs read at the head are minted from it (Decision 0021 D2).
    pub fn native_revision(&self) -> String {
        self.store
            .architecture_fingerprints_for_tests(None)
            .unwrap()
            .native_revision
    }

    /// The selected payloads' freshness per path, from the admitted Read A states.
    pub fn freshness(&self) -> BTreeMap<String, BTreeMap<i64, String>> {
        self.store
            .architecture_fingerprints_for_tests(None)
            .unwrap()
            .semantic_states
            .into_iter()
            .filter_map(|(key, state)| Some((key.path, state.freshness?.values)))
            .collect()
    }

    pub fn native(&self) -> IndexPin {
        let (graph, native, capture) = index_workspace_bundle(
            &IndexOptions::new(self.root.clone()),
            self.store.root_id(),
            &self.cancel,
            |_| {},
        )
        .unwrap();
        let writer = self.store.publication_for_tests().unwrap();
        self.store
            .publish_native(
                &graph,
                &capture,
                &native,
                &writer,
                self.store.index_baseline().unwrap(),
                &self.cancel,
            )
            .unwrap()
    }

    pub fn index_db(&self) -> PathBuf {
        let (roots, identity) = self.store.state_topology();
        roots.index_db(identity)
    }

    pub fn package_users(&self) {
        for i in 0..7 {
            fs::write(
                self.root.join(format!("npm{i}.js")),
                "import shared from 'shared'; shared();\n",
            )
            .unwrap();
        }
    }

    /// Recompute both occurrence and enclosing positions from this artifact's current bytes.
    fn definition(&self, path: &str, name: &str) -> DocSpec {
        let text = fs::read_to_string(self.root.join(path)).unwrap();
        let start = text.find(name).unwrap();
        let line = i32::try_from(text[..start].bytes().filter(|b| *b == b'\n').count()).unwrap();
        let column = i32::try_from(start - text[..start].rfind('\n').map_or(0, |i| i + 1)).unwrap();
        let declaration = if path.ends_with(".rs") {
            text.find("pub fn").or_else(|| text.find("fn "))
        } else {
            text.find("export function")
        }
        .unwrap();
        let end = text.rfind('}').unwrap() + 1;
        let position = |offset: usize| {
            let line = text[..offset].bytes().filter(|b| *b == b'\n').count();
            let column = offset - text[..offset].rfind('\n').map_or(0, |i| i + 1);
            [i32::try_from(line).unwrap(), i32::try_from(column).unwrap()]
        };
        let [begin_line, begin_column] = position(declaration);
        let [end_line, end_column] = position(end);
        let symbol = format!("scip fixture architecture 1 {name}().");
        DocSpec::new(path)
            .occurrence(
                &[line, column, column + i32::try_from(name.len()).unwrap()],
                &[begin_line, begin_column, end_line, end_column],
                &symbol,
                1,
            )
            .symbol(&symbol, 17, &[])
    }

    pub fn import(&mut self, rust: bool) -> IndexPin {
        self.serial += 1;
        let mut batch = BatchFixture::from_published(&self.index_db(), &self.root);
        let snapshot = self
            .store
            .architecture_reference_snapshot_for_tests()
            .unwrap();
        // The callee and invocation of `path`'s first measured call, as SCIP ranges.
        let first_call = |path: &str| {
            let text = fs::read_to_string(self.root.join(path)).unwrap();
            let source = snapshot
                .documents
                .iter()
                .find(|doc| doc.key.path == path)
                .unwrap();
            let call = &source.calls[0];
            let callee = call.callee_range.as_ref().unwrap();
            let position = |offset: usize| {
                let line = text[..offset].bytes().filter(|b| *b == b'\n').count();
                let column = offset - text[..offset].rfind('\n').map_or(0, |i| i + 1);
                [i32::try_from(line).unwrap(), i32::try_from(column).unwrap()]
            };
            let [line, column] = position(callee.start);
            let [end_line, end_column] = position(callee.end);
            let [call_start_line, call_start_column] = position(call.range.start);
            let [call_line, call_column] = position(call.range.end);
            (
                [line, column, end_line, end_column],
                [call_start_line, call_start_column, call_line, call_column],
            )
        };
        let (languages, docs): (&[&str], _) = if rust {
            let (callee, call) = first_call("src/caller.rs");
            let caller = self.definition("src/caller.rs", "caller").occurrence(
                &callee,
                &call,
                "scip fixture architecture 1 target().",
                0,
            );
            let mut docs = vec![self.definition("src/target.rs", "target"), caller];
            if self.every_file {
                for (path, name) in [
                    ("src/main.rs", "main"),
                    ("src/lib.rs", "root"),
                    ("src/cargo.rs", "cargo"),
                    ("src/plain.rs", "plain"),
                ] {
                    docs.push(self.definition(path, name));
                }
            }
            (&["rust"], docs)
        } else {
            batch = batch.reference("scip-typescript");
            let mut docs = vec![
                self.definition("a.ts", "alpha"),
                self.definition("b.ts", "beta"),
            ];
            if !self.every_file {
                (&["typescript"], docs)
            } else {
                // Each package user calls the external `shared` default export.
                for path in ["npm.js"]
                    .into_iter()
                    .map(str::to_owned)
                    .chain((0..7).map(|i| format!("npm{i}.js")))
                {
                    let (callee, call) = first_call(&path);
                    docs.push(DocSpec::new(&path).occurrence(
                        &callee,
                        &call,
                        "scip-typescript npm shared 1.0.0 `index.js`/default.",
                        0,
                    ));
                }
                (&["javascript", "typescript"], docs)
            }
        };
        let language = match languages {
            [language] => *language,
            _ => "",
        };
        let ordinal = batch.artifact_languages(languages, docs.clone());
        let input = self.temp.path().join(format!("input-{}.scip", self.serial));
        let output = self
            .temp
            .path()
            .join(format!("output-{}.scip", self.serial));
        fs::write(&input, batch.scip_bytes(language, &docs)).unwrap();
        let mode = crate::support::write_mode(
            self.temp.path(),
            &format!("mode-{}.json", self.serial),
            &json!({"emit": input}),
        );
        let outcome = spawn_producer(
            &ProducerSpec {
                argv: vec![
                    crate::support::stub_path().into_os_string(),
                    "--mode-file".into(),
                    mode.into_os_string(),
                    "--output".into(),
                    output.clone().into_os_string(),
                ],
                cwd: self.root.clone(),
                env: BTreeMap::new(),
                artifact: output.clone(),
                log_dir: None,
                priority: Priority::Inherited,
            },
            &Limits::default(),
            &self.cancel,
            &mut Hooks::default(),
        )
        .unwrap();
        assert_eq!(outcome.ending, trellis::producer::exec::Ending::Exited);
        assert_eq!(fs::read(&input).unwrap(), fs::read(&output).unwrap());
        batch.override_artifact_raw(ordinal, fs::read(output).unwrap());
        let (descriptor, sha) = batch.write(
            &self
                .root
                .join(format!(".trellis-semantic-batch-{}", self.serial)),
        );
        let limits = BatchLimits::PRODUCTION;
        let mut admitted = stage_batch(
            &self.store,
            &StageInput::external(&self.root).unwrap(),
            StageOwner {
                request_id: "architecture",
                incarnation: "captured",
            },
            &descriptor,
            &sha,
            &limits,
            &mut BatchCounters::default(),
            &self.cancel,
        )
        .unwrap();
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
        let writer = self.store.publication_for_tests().unwrap();
        self.store
            .publish_semantic_batch(
                &joined,
                admitted.stage_mut(),
                joined.destination_pin(),
                &writer,
                &self.cancel,
            )
            .unwrap()
    }

    pub fn catch_up(&self) -> IndexPin {
        let pin = self
            .store
            .catch_up_semantic_for_tests(&self.cancel)
            .unwrap();
        let semantic = self.store.semantic_at(pin).unwrap();
        // A changed source can legitimately cease to join its captured offsets. That is
        // distinct from losing an authenticated raw capture for every selected document.
        assert!(
            semantic
                .coverage
                .iter()
                .all(|row| !row.diagnostic.as_deref().is_some_and(
                    |diagnostic| diagnostic.starts_with("selected raw capture unavailable:")
                )),
            "catch-up lost an authenticated raw capture: {:?}",
            semantic.coverage
        );
        pin
    }

    pub fn build(&self, pin: IndexPin) -> (ArchitectureAttempt, ArchitectureCoreHandle) {
        let before = self.owner.architecture_verified_for_tests();
        // This fixture drives semantic catch-up itself and asks for `pin`'s own core. The
        // owner otherwise skips a head whose catch-up is queued (#1313 T10b).
        self.owner.architecture_decline_catchup_for_tests(pin);
        self.owner.architecture_hint();
        let deadline = Instant::now() + trellis::testing::HANG_BACKSTOP;
        loop {
            let seen = self.owner.state_version();
            if let Some(core) = self.owner.architecture_core_for_tests(pin) {
                let attempt = self
                    .owner
                    .architecture_attempts_for_tests()
                    .into_iter()
                    .find(|attempt| attempt.pin == pin && attempt.published)
                    .unwrap();
                assert!(attempt.compared, "{attempt:?}");
                assert_eq!(self.owner.architecture_verified_for_tests(), before + 1);
                assert_eq!(
                    self.owner.architecture_differences_for_tests(),
                    Vec::<String>::new(),
                    "the oracle must not mask a candidate mismatch"
                );
                let read = self.store.evidence_response().unwrap();
                let full = read.architecture_full_for_tests(pin).unwrap();
                read.finish(()).unwrap();
                assert_eq!(core.canonical().unwrap(), full);
                self.settle();
                return (attempt, core);
            }
            assert!(
                Instant::now() < deadline,
                "owner did not publish {pin:?}: {:?}",
                self.owner.architecture_attempts_for_tests()
            );
            self.owner
                .wait_state_change(seen, deadline.saturating_duration_since(Instant::now()));
        }
    }

    /// After a publication the owner takes one more turn to look at the head again. Let it
    /// end before the fixture publishes anything else: a turn that read the head only after
    /// the next native publication would build that intermediate revision unasked, and its
    /// core, published before the catch-up, would become the catch-up's base instead of the
    /// core a step names. Both bases are valid; only the expected path differs.
    fn settle(&self) {
        self.owner.await_architecture_idle_for_tests();
    }

    pub fn canonical(&self, pin: IndexPin) -> Value {
        self.owner
            .architecture_core_for_tests(pin)
            .unwrap()
            .canonical()
            .unwrap()
    }

    pub fn packages(&self, core: &ArchitectureCoreHandle) -> Value {
        let canonical = core.canonical().unwrap();
        let packages = &canonical["references"]["selected"]["data"]["externalPackages"];
        let response = self.store.evidence_response().unwrap();
        let admitted = response
            .architecture_manifests_for_tests(core.pin())
            .unwrap();
        response.finish(()).unwrap();
        let mut manifests = 0;
        for package in packages.as_array().unwrap() {
            let evidence = package["evidence"].as_array().unwrap();
            let unique: std::collections::BTreeSet<_> =
                evidence.iter().map(Value::to_string).collect();
            assert_eq!(unique.len(), evidence.len());
            for proof in evidence {
                if proof["kind"] != "manifest" {
                    continue;
                }
                manifests += 1;
                assert_eq!(proof.as_object().unwrap().len(), 10);
                let captured = admitted
                    .iter()
                    .find(|entry| {
                        proof["sourceSetId"] == entry.source_set_id && proof["path"] == entry.path
                    })
                    .unwrap();
                assert_eq!(proof["nativeRevisionId"], captured.native_revision_id);
                assert_eq!(proof["dependencyHash"], captured.dependency_hash);
                assert_eq!(
                    proof["contentHash"],
                    captured.content_hash.as_ref().unwrap().as_str()
                );
                assert!(
                    proof["importRoot"].is_string()
                        && proof["key"].is_string()
                        && proof["section"].is_string()
                        && proof.get("versionConstraint").is_some()
                );
            }
        }
        assert!(manifests >= 2, "{packages}");
        packages.clone()
    }

    pub fn expect(
        &self,
        pin: IndexPin,
        expected: Expected<'_>,
    ) -> (ArchitectureAttempt, ArchitectureCoreHandle) {
        let (attempt, core) = self.build(pin);
        let order: Vec<trellis::native_records::DocumentKey> =
            serde_json::from_value(core.canonical().unwrap()["dependencies"]["order"].clone())
                .unwrap();
        let selected = |paths: &[&str]| {
            let keys: Vec<_> = order
                .iter()
                .filter(|key| paths.contains(&key.path.as_str()))
                .cloned()
                .collect();
            assert_eq!(keys.len(), paths.len(), "every expected path is admitted");
            keys
        };
        let (references, semantic, metrics) = match expected {
            Expected::Full(reason) => {
                assert_eq!(attempt.path, ArchitectureBuildPath::Full(reason));
                (order.clone(), order.clone(), order.clone())
            }
            Expected::Incremental {
                dirty,
                patched,
                native,
                all_b,
            } => {
                let dirty = selected(dirty);
                let patched = selected(patched);
                let reused = order
                    .iter()
                    .filter(|key| !dirty.contains(key) && !patched.contains(key))
                    .cloned()
                    .collect();
                assert_eq!(
                    attempt.path,
                    ArchitectureBuildPath::Incremental {
                        dirty: dirty.clone(),
                        patched,
                        reused
                    }
                );
                let semantic = if all_b { order.clone() } else { dirty.clone() };
                (dirty, semantic, selected(native))
            }
        };
        assert_eq!(attempt.full_retries, 0);
        assert_eq!(attempt.semantic_sources, semantic);
        assert_eq!(attempt.measured_sources, metrics);
        let candidate = &attempt.executions[&ArchitectureExecutionBranch::Candidate];
        assert_eq!(candidate.file_references, references);
        assert!(candidate.references.is_some());
        assert_eq!(candidate.measured_sources, metrics);
        let oracle = &attempt.executions[&ArchitectureExecutionBranch::Oracle];
        assert_eq!(oracle.file_references, order);
        assert!(oracle.references.is_some());
        assert_eq!(oracle.measured_sources, order);
        assert_eq!(
            self.owner.architecture_build_paths_for_tests().last(),
            Some(&(pin, attempt.path.clone()))
        );
        (attempt, core)
    }

    pub fn bounded_failure(&self, pin: IndexPin, message: &str) {
        let before = self.owner.architecture_verified_for_tests();
        self.owner.architecture_hint();
        let deadline = Instant::now() + trellis::testing::HANG_BACKSTOP;
        loop {
            let seen = self.owner.state_version();
            if self
                .owner
                .architecture_build_paths_for_tests()
                .iter()
                .any(|(at, _)| *at == pin)
            {
                assert!(self.owner.architecture_core_for_tests(pin).is_none());
                let attempt = self
                    .owner
                    .architecture_attempts_for_tests()
                    .into_iter()
                    .find(|attempt| attempt.pin == pin && attempt.published)
                    .unwrap();
                assert!(attempt.compared);
                assert_eq!(self.owner.architecture_verified_for_tests(), before + 1);
                assert_eq!(
                    self.owner.architecture_differences_for_tests(),
                    Vec::<String>::new(),
                    "the oracle must not mask a candidate mismatch"
                );
                assert_eq!(
                    attempt.path,
                    ArchitectureBuildPath::Full(FullReason::IncrementalFailure)
                );
                assert_eq!(attempt.full_retries, 1);
                for trace in attempt.executions.values() {
                    assert!(trace.file_references.is_empty() && trace.measured_sources.is_empty());
                    assert!(trace.references.is_none());
                }
                let read = self.store.evidence_response().unwrap();
                let error = read.architecture_full_for_tests(pin).unwrap_err();
                read.finish(()).unwrap();
                assert_eq!(error.to_string(), message);
                self.settle();
                return;
            }
            assert!(
                Instant::now() < deadline,
                "owner did not keep bounded failure"
            );
            self.owner
                .wait_state_change(seen, deadline.saturating_duration_since(Instant::now()));
        }
    }
}
