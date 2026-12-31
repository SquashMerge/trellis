//! A run's nested Cargo workspace roots (#1636; design in `nested.rs`). Every root the plan
//! names is emitted, or inherited by a delta, inside the one run that holds the producer slot,
//! after the producer's own artifact; the batch then carries both.

use super::*;
use crate::producer::nested::{self, Root};
use crate::producer_records::{NestedRoot, NestedRoots};
use sha2::Digest;
use std::collections::BTreeSet;

/// What the nested phase hands to publication.
pub(super) struct NestedOutput {
    pub part: batch::NestedPart,
    /// A nested-only artifact's metadata, which leads `part.bytes`: what remains of the
    /// artifact when its documents are dropped.
    pub head: Vec<u8>,
    /// The documents of every root this run did not inherit: emitted ones are covered, failed
    /// ones excluded `failed`. A delta re-emits them all.
    pub reemitted: BTreeSet<String>,
    pub record: NestedRoots,
}

impl NestedOutput {
    /// Whether any root's documents are in the artifact.
    pub fn carries(&self) -> bool {
        self.part.bytes.len() > self.head.len()
            && self
                .record
                .roots
                .iter()
                .any(|root| root.outcome == "emitted")
    }

    /// The output once its documents are dropped (an import that refused the batch, #1636):
    /// every emitted root is failed, and its documents stay re-emitted.
    pub fn without_documents(&self, code: &str) -> Self {
        let mut record = self.record.clone();
        for root in &mut record.roots {
            if root.outcome == "emitted" {
                root.outcome = "failed".to_owned();
                root.via = None;
                // Its session no longer served it (#1651).
                root.build_scripts_without_output = None;
                root.build_scripts_scan = None;
                root.documents = 0;
                root.error = Some(code.to_owned());
            }
        }
        Self {
            part: batch::NestedPart {
                bytes: self.head.clone(),
                alone: self.part.alone,
                owned: self.part.owned.clone(),
                // Each dropped document's paired entry goes with it (#1690 B1a), and the run
                // returns the live memory the entries held (B2).
                expansions: Vec::new(),
                charge: crate::expansions::Budget::default(),
            },
            head: self.head.clone(),
            reemitted: self.reemitted.clone(),
            record,
        }
    }
}

/// How one root's emission ended: its rewritten bytes, their document count, its sidecar
/// (#1690 B1a), not yet decoded, and how it was emitted.
enum Emitted {
    Bytes(Vec<u8>, u64, nested::PartSidecar, &'static str),
    Failed(String),
}

/// The typed error classes that end the whole run rather than one root: the run's own state.
fn ends_run(error: &anyhow::Error) -> bool {
    let class = typed_code(error).0;
    RUN_ERRORS.contains(&class.as_str()) || class == "cancelled"
}

impl Run<'_> {
    /// The salt of every nested key of this run.
    fn nested_salt(&self) -> serde_json::Value {
        let prepared = self.prepared;
        let generated: Vec<(String, String)> = prepared
            .rules
            .generated
            .iter()
            .map(|file| {
                (
                    file.path.clone(),
                    hex::encode(sha2::Sha256::digest(&file.bytes)),
                )
            })
            .collect();
        nested::salt(
            &prepared.pin,
            &plan::settings_sha256(&prepared.settings),
            &prepared.basis.toolchain_hash,
            &generated,
        )
    }

    /// Plan the run's nested roots from its captured revision, when its producer has them.
    pub(super) fn plan_nested(&mut self) -> Result<()> {
        if !nested::applies(&self.prepared.row) {
            return Ok(());
        }
        let store = self.ctx.store;
        let revision = self.active.source_revision.clone();
        let salt = self.nested_salt();
        let row = self.prepared.row;
        let plan = store.with_native_reader(store.index_baseline()?, |reader| {
            ensure!(
                reader.header()?.revision.id == revision,
                "stale_basis: head revision changed"
            );
            nested::plan(
                reader,
                row.target.name(),
                row.target.languages(),
                &salt,
                nested::PLAN_WORK,
            )
        })?;
        self.nested = Some(plan);
        Ok(())
    }

    /// The nested record of the producer's selected base run, when a delta could be formed on
    /// it.
    pub(super) fn base_nested(
        base: &resident_use::SelectedBase,
        store: &Store,
    ) -> Option<NestedRoots> {
        let generation = base.descriptor.generation.as_ref()?;
        let (roots, identity) = store.state_topology();
        let state = StateDir::existing(roots, identity).ok()??;
        state
            .read_run_record(&generation.generation_id)
            .ok()??
            .nested_roots
    }

    /// Add the nested roots' output to what the producer phase produced: in full for a full
    /// batch, and for a delta every root whose key differs from the one its base run recorded.
    /// A delta's roots may start their own sessions; a full batch uses only live ones.
    pub(super) fn attach_nested(
        &mut self,
        produced: &mut Produced,
        resident: Option<(&ResidentOwner, &resident_use::Driver)>,
    ) -> Result<()> {
        if self.nested.is_none() {
            return Ok(());
        }
        let store = self.ctx.store;
        let base = match &produced.delta {
            Some(delta) => selected_base(store, self.prepared.row.target.name())?
                .filter(|base| base.descriptor_sha256 == delta.base.base_descriptor_sha256)
                .and_then(|base| Self::base_nested(&base, store)),
            None => None,
        };
        let so_far = self.root_bytes_kept()?;
        let start = produced.delta.is_some();
        let output = self.nested_phase(base.as_ref(), None, resident, start, so_far)?;
        if let (Some(delta), Some(output)) = (&mut produced.delta, &output) {
            // The root's server never re-emits a nested root's document: that root's own
            // analysis does, or the delta inherits it.
            delta
                .reemitted
                .retain(|path| !output.part.owned.contains(path));
            delta.reemitted.extend(output.reemitted.iter().cloned());
        }
        produced.nested = output;
        Ok(())
    }

    /// The bytes of the producer's own artifact that the batch keeps: its copies of planned
    /// roots' documents are dropped when the batch is written, so they count toward nothing.
    /// Read through the batch's bound, as batch writing reads it.
    fn root_bytes_kept(&self) -> Result<u64> {
        let path = self.dir.join(ARTIFACT_PATH);
        let length = fs::metadata(&path).map_or(0, |meta| meta.len());
        let owned = self
            .nested
            .as_ref()
            .map(nested::Plan::nested_documents)
            .unwrap_or_default();
        if length == 0 || owned.is_empty() {
            return Ok(length);
        }
        let artifact = batch::read_bounded(
            &path,
            crate::semantic_batch::BatchLimits::PRODUCTION.artifact_bytes,
        )?;
        let copies: BTreeSet<String> = batch::scan_artifact(&artifact)?
            .documents
            .intersection(&owned)
            .cloned()
            .collect();
        if copies.is_empty() {
            return Ok(artifact.len() as u64);
        }
        Ok(batch::without_documents(&artifact, &copies)?.len() as u64)
    }

    /// A delta that leaves the root workspace's server alone (#1636): when the root
    /// workspace's documents equal its base's and a nested root changed, the delta inherits
    /// every root workspace document and carries only the changed roots. `None` when the run
    /// goes on as usual.
    pub(super) fn nested_only(
        &mut self,
        owner: &ResidentOwner,
        driver: &resident_use::Driver,
    ) -> Result<Option<Produced>> {
        let Some(plan) = self.nested.clone().filter(|plan| !plan.roots.is_empty()) else {
            return Ok(None);
        };
        if self.active.full || !driver.is_native() {
            return Ok(None);
        }
        let store = self.ctx.store;
        let prepared = self.prepared;
        let row = prepared.row;
        let Some(base) = selected_base(store, row.target.name())? else {
            return Ok(None);
        };
        let Some(recorded) = Self::base_nested(&base, store) else {
            return Ok(None);
        };
        let inherited = |root: &Root| {
            recorded
                .roots
                .iter()
                .any(|r| r.path == root.dir && r.key == root.key)
        };
        if recorded.root_key != plan.root_key || plan.roots.iter().all(inherited) {
            return Ok(None);
        }
        // A changed root that a `path` entry outside it names may be loaded by the checkout
        // root's analysis too, whose dependents then change: that step goes through its server.
        if plan
            .roots
            .iter()
            .any(|root| !inherited(root) && plan.named_outside.contains(&root.dir))
        {
            return Ok(None);
        }
        let table =
            resident_generation(profiles::run_generation(&row, &prepared.resolution), driver);
        let ours = resident_use::Ours {
            pin: prepared.pin.clone(),
            trust: row.trust,
            runtime: table.runtime,
            settings_sha256: plan::settings_sha256(&prepared.settings),
            components: crate::batch_descriptor::DescriptorComponents {
                toolchain_hash: prepared.basis.toolchain_hash.clone(),
                config_hash: prepared.basis.config_hash.clone(),
                dependency_hash: prepared.basis.dependency_hash.clone(),
            },
            source_set_id: prepared.basis.source_set_id.clone(),
            expansions: driver.writes_expansions(),
        };
        let mode = resident_use::decide(&resident_use::ModeFacts {
            qualified: Some(prepared.pin.version.as_str()),
            full_requested: false,
            emitted: Some(""),
            inputs_changed: false,
            base: Some(&base),
            ours: &ours,
        });
        let Mode::Delta { base: delta, .. } = mode else {
            return Ok(None);
        };
        if self.root_needs_step(owner, driver, &plan, &delta)? {
            return Ok(None);
        }
        let project_root = StageInput::generated(
            Path::new(store.workspace_root()),
            GenerationOrigin::TrellisRun,
            &self.active.run_id,
            &self.dir,
        )?
        .project_roots[0]
            .clone();
        let metadata = nested::metadata(
            crate::scip_vocab::scip_tool_name(&prepared.pin.name),
            &base.descriptor.producer.version,
            &project_root,
        );
        if !self.transition(RunState::Running)? {
            anyhow::bail!("cancelled");
        }
        let Some(output) = self.nested_phase(
            Some(&recorded),
            Some(metadata),
            Some((owner, driver)),
            true,
            0,
        )?
        else {
            return Ok(None);
        };
        self.recorder.update(|record| {
            record.resident = Some("resident: delta (nested roots only)".to_owned());
        })?;
        Ok(Some(Produced {
            diagnostics: None,
            frozen: false,
            driver: Some(driver.clone()),
            delta: Some(batch::DeltaSpec {
                base: delta,
                reemitted: output.reemitted.clone(),
                base_expansions: base.descriptor.extensions.is_some(),
            }),
            nested: Some(output),
            expansions: None,
        }))
    }

    /// Emit the plan's roots. `base` is the nested record of a delta's base run: a root whose
    /// key it records is inherited. `alone` is the metadata of an artifact that holds only
    /// nested documents. `resident` lends roots their sessions; `start` lets a root start one.
    /// `so_far` is the size of the producer's own artifact. A failure of one root leaves its
    /// documents `failed`; only the run's own state (a moved head, a busy store, a cancel) ends
    /// the run.
    pub(super) fn nested_phase(
        &mut self,
        base: Option<&NestedRoots>,
        alone: Option<scip::types::Metadata>,
        resident: Option<(&ResidentOwner, &resident_use::Driver)>,
        start: bool,
        so_far: u64,
    ) -> Result<Option<NestedOutput>> {
        let Some(plan) = self.nested.clone() else {
            return Ok(None);
        };
        let (roots, identity) = self.ctx.store.state_topology();
        let state = StateDir::open(roots, identity)?;
        let cache = nested::Cache::new(state.path());
        let limit = plan::effective_limits(self.prepared.limits).artifact_bytes;
        // A nested-only artifact names the run's project root and the base's tool version; that
        // header counts toward the artifact bound with every root's documents.
        let head = match &alone {
            Some(metadata) => protobuf::Message::write_to_bytes(&scip::types::Index {
                metadata: Some(metadata.clone()).into(),
                ..Default::default()
            })?,
            None => Vec::new(),
        };
        let mut output = NestedOutput {
            part: batch::NestedPart {
                bytes: head.clone(),
                alone: alone.is_some(),
                owned: plan.nested_documents(),
                expansions: Vec::new(),
                charge: crate::expansions::Budget::default(),
            },
            head: head.clone(),
            reemitted: BTreeSet::new(),
            record: NestedRoots {
                root_key: plan.root_key.clone(),
                root_emitted: alone.is_none(),
                roots: Vec::new(),
                skipped: plan.skipped.clone(),
            },
        };
        let mut total = so_far + head.len() as u64;
        for root in &plan.roots {
            if self.cancelled() {
                anyhow::bail!("cancelled");
            }
            let recorded = base.and_then(|base| base.roots.iter().find(|r| r.path == root.dir));
            if let Some(recorded) = recorded.filter(|recorded| recorded.key == root.key) {
                output.record.roots.push(NestedRoot {
                    path: root.dir.clone(),
                    key: root.key.clone(),
                    outcome: "inherited".to_owned(),
                    via: None,
                    documents: recorded.documents,
                    error: None,
                    build_scripts_without_output: None,
                    build_scripts_scan: None,
                });
                continue;
            }
            output.reemitted.extend(root.documents.iter().cloned());
            // A hit stored with a sidecar brings it undecoded, and only when it fits what the
            // run's expansion budget has left; one stored without brings none, so its
            // documents are `bare` (#1690 B1a, B2).
            let emitted = match cache.get(&root.session, &root.key, limit, self.expansions.bytes) {
                Some(hit) => Emitted::Bytes(hit.bytes, hit.documents, hit.expansions, "cache"),
                None => {
                    let fresh = match resident {
                        Some((owner, driver)) => {
                            match self.nested_session(owner, driver, root, start) {
                                Ok(Some((artifact, sidecar))) => {
                                    Some(Ok((artifact, sidecar, "session")))
                                }
                                Ok(None) => None,
                                Err(error) if ends_run(&error) => return Err(error),
                                // Its sidecar does not fit what the run's expansion budget has
                                // left: the root fails, as one over the artifact bound does.
                                Err(error) if typed_code(&error).0 == "limit_exceeded" => {
                                    Some(Err(error))
                                }
                                Err(error) => {
                                    let _ = writeln_stderr(&format!(
                                        "nested root {} session: {error:#}",
                                        root.dir
                                    ));
                                    None
                                }
                            }
                        }
                        None => None,
                    };
                    let fresh = match fresh {
                        Some(fresh) => fresh,
                        None => self
                            .nested_one_shot(root)
                            .map(|artifact| (artifact, None, "oneShot")),
                    };
                    match fresh {
                        Err(error) if ends_run(&error) => return Err(error),
                        Err(error) => Emitted::Failed(typed_code(&error).1),
                        Ok((artifact, sidecar, via)) => {
                            match nested::rewrite(&artifact, root, None) {
                                Ok((bytes, documents)) => {
                                    if let Err(error) = cache.put(
                                        &root.session,
                                        &root.key,
                                        &bytes,
                                        documents,
                                        sidecar.as_ref(),
                                    ) {
                                        let _ = writeln_stderr(&format!(
                                            "nested root {} output not cached: {error:#}",
                                            root.dir
                                        ));
                                    }
                                    let sidecar = match sidecar {
                                        Some(validated) => nested::PartSidecar::Session(validated),
                                        None => nested::PartSidecar::None,
                                    };
                                    Emitted::Bytes(bytes, documents, sidecar, via)
                                }
                                Err(error) => Emitted::Failed(typed_code(&error).1),
                            }
                        }
                    }
                }
            };
            // A part is accepted only when its documents are its root's, it fits the artifact
            // bound, and its sidecar entries fit what the run's expansion budget has left: the
            // entries are decoded only then, and stay charged while they are kept (B2).
            let kept = match emitted {
                Emitted::Bytes(bytes, documents, sidecar, via) => {
                    let checked = nested::accept_part(
                        &mut self.expansions,
                        total,
                        limit,
                        &bytes,
                        &sidecar,
                        root,
                    );
                    checked
                        .map(|entries| (bytes, documents, entries, via))
                        .map_err(|error| typed_code(&error).1)
                }
                Emitted::Failed(code) => Err(code),
            };
            match kept {
                Ok((bytes, documents, kept, via)) => {
                    total += bytes.len() as u64;
                    output.part.bytes.extend_from_slice(&bytes);
                    output
                        .part
                        .expansions
                        .extend(kept.entries.unwrap_or_default());
                    output.part.charge += kept.charge;
                    output.record.roots.push(NestedRoot {
                        path: root.dir.clone(),
                        key: root.key.clone(),
                        outcome: "emitted".to_owned(),
                        via: Some(via.to_owned()),
                        documents,
                        error: None,
                        build_scripts_without_output: None,
                        build_scripts_scan: None,
                    });
                }
                Err(code) => {
                    let _ = writeln_stderr(&format!("nested root {} failed: {code}", root.dir));
                    output.record.roots.push(NestedRoot {
                        path: root.dir.clone(),
                        key: root.key.clone(),
                        outcome: "failed".to_owned(),
                        via: None,
                        documents: 0,
                        error: Some(code),
                        build_scripts_without_output: None,
                        build_scripts_scan: None,
                    });
                }
            }
        }
        // What each root's last session ran without output (#1651), on a root that session
        // served: a root that fell back to its one-shot run, or failed, carries none.
        for recorded in &mut output.record.roots {
            let scan = self.nested_build_scripts.remove(&recorded.path);
            if let Some(scan) = scan.filter(|_| recorded.via.as_deref() == Some("session")) {
                (
                    recorded.build_scripts_without_output,
                    recorded.build_scripts_scan,
                ) = scan.fields();
            }
        }
        Ok(Some(output))
    }

    /// One root, analysed alone by the batch command in `<run>/nested/<session>/`: a worktree of
    /// the root's captured files, the command's own private directories and build data. Its
    /// artifact's bytes, or the typed reason it has none.
    fn nested_one_shot(&mut self, root: &Root) -> Result<Vec<u8>> {
        let store = self.ctx.store;
        let prepared = self.prepared;
        let row = prepared.row;
        let revision = self.active.source_revision.clone();
        let dir = self.dir.join("nested").join(&root.session);
        let dir_text = dir
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("invalid_request: non-UTF8 run directory"))?
            .to_owned();
        let parent = self.dir.join("nested");
        if fs::symlink_metadata(&parent).is_err() {
            private_dir(&parent)?;
        }
        if fs::symlink_metadata(&dir).is_ok() {
            fs::remove_dir_all(&dir).context("producer_failed: nested directory cleanup")?;
        }
        private_dir(&dir)?;
        store.with_native_reader(store.index_baseline()?, |reader| {
            ensure!(
                reader.header()?.revision.id == revision,
                "stale_basis: head revision changed"
            );
            worktree::sync_scoped(
                reader,
                &prepared.rules,
                &dir,
                None,
                row.target.languages(),
                &revision,
                Some(&root.dir),
                &self.active.cancel,
            )
        })?;
        for name in ["home", "tmp", "out", "logs"] {
            private_dir(&dir.join(name))?;
        }
        let command = profiles::command(
            &row,
            &prepared.resolution,
            &prepared.declared,
            self.ctx.stub,
            &prepared.pin,
            &prepared.rules,
            &dir_text,
            prepared.limits.memory_mib,
        );
        if !command.bin_links.is_empty() {
            worktree::write_bin_links(&dir, &command.bin_links)?;
        }
        let build_data = plan::build_data_key(prepared);
        if let Some(key) = &build_data
            && let Err(error) = self.recorder.state.take_build_data(
                &root.session,
                key,
                &dir.join("target"),
                &build_data_fault,
            )
        {
            let _ = writeln_stderr(&format!("nested build data not reused: {error:#}"));
            let target = dir.join("target");
            if fs::symlink_metadata(&target).is_ok() {
                fs::remove_dir_all(&target).context("remove an uncertain build-data target")?;
            }
        }
        let spec = ProducerSpec {
            argv: command.argv.iter().map(OsString::from).collect(),
            cwd: dir.join("worktree"),
            env: command.env.clone(),
            artifact: dir.join(ARTIFACT_PATH),
            log_dir: Some(dir.join("logs")),
            priority: priority_of(self.active.origin),
        };
        let limits = plan::effective_limits(prepared.limits);
        let outcome = {
            let active = self.active;
            let recorder = &mut self.recorder;
            let mut on_spawn = |process: &ProcessIdentity| {
                active.control().process = Some(*process);
                let _ = recorder.update(|record| record.process = Some(*process));
                test_hook("TRELLIS_TEST_PRODUCER_NESTED_SPAWNED_SOCKET");
            };
            let mut hooks = Hooks {
                spawned: Some(&mut on_spawn),
                ..Hooks::default()
            };
            exec::spawn_producer(&spec, &limits, &self.active.cancel, &mut hooks)
        };
        self.active.control().process.take();
        let outcome = outcome.context("producer_failed: nested producer did not start")?;
        let diagnostics = outcome.diagnostics;
        let ended_cleanly = match outcome.ending {
            Ending::Cancelled => true,
            Ending::Exited => diagnostics.exit.code == Some(0),
            Ending::TimedOut | Ending::LimitExceeded(_) => false,
        };
        if let Some(key) = &build_data
            && ended_cleanly
            && diagnostics.group_status == GroupStatus::Empty
        {
            match self.recorder.state.stage_build_data(
                &root.session,
                key,
                &dir.join("target"),
                BUILD_DATA_MAX_BYTES,
                &build_data_fault,
            ) {
                Ok(BuildDataStage::Staged(mut staged)) => {
                    if let Err(error) = staged.commit(&build_data_fault) {
                        let _ = writeln_stderr(&format!("nested build data not kept: {error:#}"));
                    }
                }
                Ok(BuildDataStage::Absent | BuildDataStage::TooLarge) => {}
                Err(error) => {
                    let _ = writeln_stderr(&format!("nested build data not kept: {error:#}"));
                }
            }
        }
        match outcome.ending {
            Ending::Cancelled => anyhow::bail!("cancelled"),
            Ending::TimedOut => anyhow::bail!("timed_out"),
            Ending::LimitExceeded(kind) => anyhow::bail!("limit_exceeded: {}", kind.reason()),
            Ending::Exited => {}
        }
        let artifact = dir.join(ARTIFACT_PATH);
        let written = fs::symlink_metadata(&artifact).is_ok_and(|meta| meta.is_file());
        if !diagnostics
            .exit
            .code
            .is_some_and(|code| profiles::exit_writes_index(&row, code))
            || (diagnostics.exit.code != Some(0)
                && !(written && batch::names_a_document(&artifact)))
        {
            anyhow::bail!("producer_failed: nested exit {:?}", diagnostics.exit.code);
        }
        ensure!(written, "producer_output_missing: nested artifact");
        // A group not proven empty may still write the file: the bounded read takes the bytes
        // the batch carries, never past the bound, and only Trellis writes the batch's copy.
        batch::read_bounded(&artifact, limits.artifact_bytes)
    }

    /// One root's emission by its resident session: a `full` request on a warm driver, which
    /// equals the batch command's output for the pinned engine. `Ok(None)` when no session is
    /// lent (the run then runs the batch command); an error fails the session, and the run
    /// falls back to the batch command unless the error is the run's own.
    fn nested_session(
        &mut self,
        owner: &ResidentOwner,
        driver: &resident_use::Driver,
        root: &Root,
        start: bool,
    ) -> Result<Option<SessionOutput>> {
        for restarted in [false, true] {
            match self.nested_session_once(owner, driver, root, start)? {
                SessionUse::Emitted(bytes, sidecar) => return Ok(Some((bytes, sidecar))),
                SessionUse::Refused => return Ok(None),
                SessionUse::Restart if !restarted => continue,
                SessionUse::Restart => anyhow::bail!("resident: inputs changed after a restart"),
            }
        }
        Ok(None)
    }

    /// The server key of `driver`'s resident command, as `use_resident_once` computes it: a
    /// root's session and the checkout root's server share it.
    fn resident_key(&self, driver: &resident_use::Driver) -> Result<String> {
        let prepared = self.prepared;
        let row = prepared.row;
        let key_command = resident_use::command(
            &row,
            &prepared.resolution,
            &prepared.declared,
            self.ctx.stub,
            &prepared.pin,
            &prepared.rules,
            resident_use::SERVER_PLACEHOLDER,
            prepared.limits.memory_mib,
            driver,
        )?;
        let template = plan::template_sha256(prepared, self.environment);
        let trust = match row.trust {
            TrustProfile::Restricted => "restricted",
            TrustProfile::Trusted => "trusted",
        };
        let argv: Vec<OsString> = key_command.argv.iter().map(OsString::from).collect();
        Ok(resident::server_key(
            &template,
            trust,
            &argv,
            &key_command.env,
        ))
    }

    /// Whether the checkout root's server must see this step itself (#1636): a nested-only
    /// delta leaves it alone only when it is live and answers that no path of the step is an
    /// input of its own build scripts or proc macros. It is asked with a delta from a revision
    /// it is not at: the driver checks the step's paths for a reload before anything else,
    /// and otherwise answers `stateMismatch`; either way it applies nothing. A server that is
    /// not live, or any other answer, keeps the run on its usual path.
    fn root_needs_step(
        &mut self,
        owner: &ResidentOwner,
        driver: &resident_use::Driver,
        plan: &nested::Plan,
        base: &crate::batch_descriptor::DeltaBase,
    ) -> Result<bool> {
        let prepared = self.prepared;
        let row = prepared.row;
        let limits = plan::effective_limits(prepared.limits);
        let request = AcquireRequest {
            producer: row.target.name().to_owned(),
            key: self.resident_key(driver)?,
            memory_bytes: limits.memory_bytes,
            timeout: limits.timeout,
            prepare: Box::new(|_| anyhow::bail!("resident: a probe starts no server")),
            handshake: resident_use::handshake(driver, prepared.pin.version.clone()),
            build_data: plan::build_data_key(prepared),
            start: false,
            nested: None,
        };
        let mut lease = match owner.acquire_server(request, &self.active.cancel) {
            Ok(lease) => lease,
            Err(Refusal::Cancelled) => anyhow::bail!("cancelled"),
            Err(refusal) => {
                // The usual path would only see the back-off of a server stopped at its bound.
                if refusal.fallback() == ResidentFallback::MemoryLimit {
                    self.probe_failure = Some((refusal.code(), refusal.fallback()));
                }
                return Ok(true);
            }
        };
        let store = self.ctx.store;
        let (roots, identity) = store.state_topology();
        let server =
            StateDir::open(roots, identity)?.resident_dir(row.target.name(), lease.server_id())?;
        let Some(previous) = resident_use::read_manifest(&server)? else {
            lease.complete();
            return Ok(true);
        };
        let revision = self.active.source_revision.clone();
        let step = store.with_native_reader(store.index_baseline()?, |reader| {
            ensure!(
                reader.header()?.revision.id == revision,
                "stale_basis: head revision changed"
            );
            worktree::document_step(
                reader,
                Some(&previous),
                row.target.languages(),
                &self.active.cancel,
            )
        });
        let (mut synced, _) = match step {
            Ok(step) => step,
            Err(error) => {
                lease.complete();
                return Err(error);
            }
        };
        // As the root's own use does: a nested root's documents reach it among `others`.
        for list in [&mut synced.changed, &mut synced.added, &mut synced.deleted] {
            let (moved, kept): (Vec<String>, Vec<String>) = std::mem::take(list)
                .into_iter()
                .partition(|path| plan.hidden_from_root(path));
            *list = kept;
            synced.others.extend(moved);
        }
        synced.others.sort();
        let probe = resident_use::Step {
            changed: &synced.changed,
            added: &synced.added,
            deleted: &synced.deleted,
            others: &synced.others,
        };
        let use_id = Uuid::new_v4().simple().to_string();
        let op = Op::Delta {
            from: format!("probe-{use_id}"),
            base: base.clone(),
            typescript: None,
        };
        let project_root = format!("file://{}/", server.join("worktree").display());
        test_hook("TRELLIS_TEST_PRODUCER_NESTED_PROBE_SOCKET");
        match self.exchange(
            &mut lease,
            driver,
            &use_id,
            &revision,
            &project_root,
            &op,
            probe,
        ) {
            Ok(Exchanged::Done(Reply::StateMismatch)) => {
                lease.complete();
                Ok(false)
            }
            Ok(Exchanged::Done(Reply::Reload { .. })) => {
                // The next use of the server restarts it, as the driver asked.
                lease.complete();
                Ok(true)
            }
            Ok(Exchanged::NotSent) => {
                lease.complete();
                anyhow::bail!("cancelled")
            }
            Ok(Exchanged::Cancelled) => {
                lease.discard("stopped: use cancelled");
                anyhow::bail!("cancelled")
            }
            Ok(Exchanged::Done(_)) => {
                lease.discard("stopped: unexpected probe reply");
                Ok(true)
            }
            Err(error) => {
                let failure = use_failed(lease.breach(), &error);
                lease.fail(&failure.0);
                self.probe_failure = Some(failure);
                Ok(true)
            }
        }
    }

    fn nested_session_once(
        &mut self,
        owner: &ResidentOwner,
        driver: &resident_use::Driver,
        root: &Root,
        start: bool,
    ) -> Result<SessionUse> {
        let prepared = self.prepared;
        let row = prepared.row;
        let limits = plan::effective_limits(prepared.limits);
        let key = self.resident_key(driver)?;
        let prepare = {
            let store = self.ctx.store.clone();
            let rules = prepared.rules.clone();
            let resolution = prepared.resolution.clone();
            let declared = prepared.declared.clone();
            let stub = self.ctx.stub.cloned();
            let pin = prepared.pin.clone();
            let memory_mib = prepared.limits.memory_mib;
            let revision = self.active.source_revision.clone();
            let cancel = self.active.cancel.clone();
            let driver = driver.clone();
            let build_data = plan::build_data_key(prepared);
            let scope = root.dir.clone();
            let session = root.session.clone();
            Box::new(move |dir: &Path| -> Result<ProducerSpec> {
                resident_use::prepare_dirs(dir, &driver)?;
                let synced = store
                    .with_native_reader(store.index_baseline()?, |reader| {
                        ensure!(
                            reader.header()?.revision.id == revision,
                            "stale_basis: head revision changed"
                        );
                        worktree::sync_scoped(
                            reader,
                            &rules,
                            dir,
                            None,
                            row.target.languages(),
                            &revision,
                            Some(&scope),
                            &cancel,
                        )
                    })
                    .map_err(|error| {
                        let (class, line) = typed_code(&error);
                        if RUN_ERRORS.contains(&class.as_str()) {
                            anyhow::Error::new(resident::RunStateError(line))
                        } else {
                            error
                        }
                    })?;
                resident_use::write_manifest(dir, &synced.manifest)?;
                if let Some(key) = &build_data {
                    let target = dir.join("target");
                    let (roots, identity) = store.state_topology();
                    let taken = StateDir::open(roots, identity).and_then(|state| {
                        state.take_build_data(&session, key, &target, &build_data_fault)
                    });
                    if let Err(error) = taken {
                        let _ =
                            writeln_stderr(&format!("resident build data not reused: {error:#}"));
                        if fs::symlink_metadata(&target).is_ok() {
                            fs::remove_dir_all(&target)
                                .context("remove an uncertain build-data target")?;
                        }
                    }
                }
                let text = dir
                    .to_str()
                    .ok_or_else(|| anyhow::anyhow!("invalid_request: non-UTF8 server directory"))?;
                let command = resident_use::command(
                    &row,
                    &resolution,
                    &declared,
                    stub.as_ref(),
                    &pin,
                    &rules,
                    text,
                    memory_mib,
                    &driver,
                )?;
                Ok(ProducerSpec {
                    argv: command.argv.iter().map(OsString::from).collect(),
                    cwd: dir.join("worktree"),
                    env: command.env,
                    artifact: dir.join("out"),
                    log_dir: Some(dir.join("logs")),
                    // Only automatic runs use a server.
                    priority: Priority::Low,
                })
            })
        };
        let request = AcquireRequest {
            producer: root.session.clone(),
            key,
            memory_bytes: limits.memory_bytes,
            timeout: limits.timeout,
            prepare,
            handshake: resident_use::handshake(driver, prepared.pin.version.clone()),
            build_data: plan::build_data_key(prepared),
            start,
            nested: Some(resident::NestedAcquire {
                cap: nested::MAX_NESTED_SESSIONS,
            }),
        };
        let mut lease = match owner.acquire_server(request, &self.active.cancel) {
            Ok(lease) => lease,
            Err(Refusal::Cancelled) => anyhow::bail!("cancelled"),
            Err(Refusal::RunFailed(line)) => anyhow::bail!("{line}"),
            Err(_) => return Ok(SessionUse::Refused),
        };
        test_hook("TRELLIS_TEST_PRODUCER_NESTED_LEASED_SOCKET");
        // The session ran its root's build scripts at start; one that left no output makes its
        // whole package a build input (#1651). A restarted session replaces the root's entry.
        if profiles::keeps_build_data(&row) {
            let (roots, identity) = self.ctx.store.state_topology();
            let server = StateDir::open(roots, identity)
                .and_then(|state| state.resident_dir(&root.session, lease.server_id()));
            match server {
                Ok(server) => {
                    let scan = resident_use::build_scripts_without_output(&server.join("target"));
                    self.nested_build_scripts.insert(root.dir.clone(), scan);
                }
                Err(error) => {
                    lease.complete();
                    return Err(error);
                }
            }
        }
        match self.drive_nested(&mut lease, driver, root) {
            Ok(SessionUse::Restart) => {
                lease.discard("stopped: inputs changed");
                Ok(SessionUse::Restart)
            }
            Ok(used) => {
                lease.complete();
                Ok(used)
            }
            Err(error) => {
                if self.cancelled() {
                    lease.discard("stopped: use cancelled");
                    anyhow::bail!("cancelled");
                }
                let class = typed_code(&error).0;
                if RUN_ERRORS.contains(&class.as_str()) {
                    lease.discard(&format!("stopped: run failed ({class})"));
                    return Err(error);
                }
                let (note, _) = use_failed(lease.breach(), &error);
                lease.fail(&note);
                Err(error)
            }
        }
    }

    /// The leased part of a root's session use: bring its worktree to the run's revision, ask
    /// for a full emission, check the echo, and take the artifact out of the server.
    fn drive_nested(
        &mut self,
        lease: &mut ResidentLease,
        driver: &resident_use::Driver,
        root: &Root,
    ) -> Result<SessionUse> {
        let store = self.ctx.store;
        let prepared = self.prepared;
        let row = prepared.row;
        let revision = self.active.source_revision.clone();
        let (roots, identity) = store.state_topology();
        let server =
            StateDir::open(roots, identity)?.resident_dir(&root.session, lease.server_id())?;
        let previous = resident_use::read_manifest(&server)?
            .ok_or_else(|| anyhow::anyhow!("producer_state_corrupt: no worktree.json"))?;
        let synced = if previous.revision == revision {
            worktree::Synced {
                manifest: previous.clone(),
                ..worktree::Synced::default()
            }
        } else {
            store.with_native_reader(store.index_baseline()?, |reader| {
                ensure!(
                    reader.header()?.revision.id == revision,
                    "stale_basis: head revision changed"
                );
                worktree::sync_scoped(
                    reader,
                    &prepared.rules,
                    &server,
                    Some(&previous),
                    row.target.languages(),
                    &revision,
                    Some(&root.dir),
                    &self.active.cancel,
                )
            })?
        };
        // The driver loaded the root's manifests, lockfile and settings once.
        if synced.inputs_changed {
            return Ok(SessionUse::Restart);
        }
        let step = resident_use::Step {
            changed: &synced.changed,
            added: &synced.added,
            deleted: &synced.deleted,
            others: &synced.others,
        };
        let project_root = format!("file://{}/", server.join("worktree").display());
        let use_id = Uuid::new_v4().simple().to_string();
        let reply = match self.exchange(
            lease,
            driver,
            &use_id,
            &revision,
            &project_root,
            &Op::Full,
            step,
        )? {
            Exchanged::Done(reply) => reply,
            Exchanged::Cancelled | Exchanged::NotSent => anyhow::bail!("cancelled"),
        };
        let (documents, expansions) = match reply {
            Reply::Full {
                documents,
                expansions,
                ..
            } => (documents, expansions),
            Reply::Reload { .. } => return Ok(SessionUse::Restart),
            Reply::Cancelled { .. } => anyhow::bail!("cancelled"),
            _ => anyhow::bail!("resident: unexpected nested reply"),
        };
        let artifact = server.join(resident_use::output_path(&use_id));
        let bytes = batch::read_bounded(
            &artifact,
            plan::effective_limits(prepared.limits).artifact_bytes,
        )?;
        fs::remove_file(&artifact).context("resident: remove artifact")?;
        let mut sidecar = None;
        if driver.is_native() {
            let emitted = batch::scan_artifact(&bytes)?.documents;
            resident_use::check_documents(documents.as_deref(), &emitted, &synced.manifest)?;
            // The part's sidecar is validated with its own artifact, against what the run's
            // expansion budget has left, before the part is accepted (#1690 B2): an invalid one
            // sends the root to its one-shot run, and one over the budget fails the root. It is
            // validated on a copy of the budget: the accumulator charges the part only when it
            // keeps it.
            if driver.writes_expansions() {
                let mut trial = self.expansions;
                sidecar = Some(resident_use::check_expansions(
                    &server,
                    &use_id,
                    expansions.as_ref(),
                    &bytes,
                    documents.as_deref(),
                    &mut trial,
                )?);
            }
        }
        let mut manifest = synced.manifest;
        manifest.emitted = Some(revision);
        resident_use::write_manifest(&server, &manifest)?;
        Ok(SessionUse::Emitted(bytes, sidecar))
    }
}

/// A session's artifact and its validated sidecar, when its driver writes one (#1690).
type SessionOutput = (Vec<u8>, Option<crate::expansions::ValidatedSidecar>);

/// How one session use ended.
enum SessionUse {
    /// The artifact, and its validated sidecar when the driver writes one (#1690).
    Emitted(Vec<u8>, Option<crate::expansions::ValidatedSidecar>),
    /// No server was lent.
    Refused,
    /// The session's inputs changed, or its driver asked for a new server.
    Restart,
}
