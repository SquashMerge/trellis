//! Delta batch admission (#1416): the base a delta names, admission rules 1–3 and the stage
//! rows that let the coverage pass check rule 4, then the base artifacts the effective batch
//! joins. A failure here is `invalid_request: delta base`, except a base that is no longer the
//! base of the producer's selection, which is `stale_basis: base batch changed`.
use super::{
    BatchCounters,
    admit::{ArtifactSide, NativeSource, Passes, check_cancel},
    descriptor::{DeltaBase, Descriptor},
};
use crate::{
    producer_pin::delta_qualified,
    scip_admission::{PinnedProducer, admission},
    scip_raw,
    store::{
        Store,
        producer_state::StateDir,
        staging::{StagedDeltaBase, artifact_file},
    },
};
use anyhow::{Result, anyhow};
use rusqlite::{Connection, params};
use std::path::Path;

/// The typed failure of a delta whose base is malformed, missing or not admissible.
fn delta_base() -> anyhow::Error {
    admission("delta base").into()
}

/// The terminal failure of a delta whose base is no longer its producer's selected base.
pub(crate) const BASE_BATCH_CHANGED: &str = "stale_basis: base batch changed";

/// Checks that the head still selects `base_batch_id` as `producer`'s base.
pub(crate) fn check_base_selected(store: &Store, producer: &str, base_batch_id: i64) -> Result<()> {
    if store.head_selection_base(producer)? != Some(base_batch_id) {
        return Err(anyhow!(BASE_BATCH_CHANGED));
    }
    Ok(())
}

/// Admits the base a delta descriptor names and stages it: the `delta_base` row and, for
/// rule 4, the base's documents of the producer's languages at C with their dispositions.
pub(crate) fn admit_base(
    store: &Store,
    descriptor: &Descriptor,
    producer: &PinnedProducer,
    conn: &Connection,
    cancel: &crate::model::CancelFlag,
) -> Result<StagedDeltaBase> {
    let base: &DeltaBase = descriptor.delta.as_ref().ok_or_else(delta_base)?;
    descriptor.check_delta()?;
    if !delta_qualified(producer) {
        return Err(delta_base());
    }
    // Rule 1: a full batch of the same producer, still its selection's base.
    let row = store
        .delta_base_row(
            &producer.name,
            &base.base_descriptor_sha256,
            &base.base_source_revision,
        )?
        .ok_or_else(delta_base)?;
    if row.base_batch_id.is_some() {
        return Err(delta_base());
    }
    let base_descriptor = Descriptor::parse(&row.descriptor_bytes)?;
    if base_descriptor.delta.is_some() || base_descriptor.check_producer()? != *producer {
        return Err(delta_base());
    }
    check_base_selected(store, &producer.name, row.batch_id)?;
    // Rule 2: the same producer descriptor, trust profile, runtime and settings.
    let (Some(generation), Some(base_generation)) =
        (&descriptor.generation, &base_descriptor.generation)
    else {
        return Err(delta_base());
    };
    if base_descriptor.producer != descriptor.producer
        || base_descriptor.trust_origin != descriptor.trust_origin
        || base_descriptor.profile_id != descriptor.profile_id
        || base_generation.origin != generation.origin
        || base_generation.trust_profile != generation.trust_profile
        || base_generation.runtime != generation.runtime
    {
        return Err(delta_base());
    }
    let (roots, identity) = store.state_topology();
    let state = StateDir::open(roots, identity).map_err(|_| delta_base())?;
    let settings = |run: &str| {
        state
            .read_run_record(run)
            .ok()
            .flatten()
            .and_then(|record| record.settings_sha256)
    };
    let delta_settings = settings(&generation.generation_id).ok_or_else(delta_base)?;
    if settings(&base_generation.generation_id) != Some(delta_settings) {
        return Err(delta_base());
    }
    // A sidecar-bearing delta's inherited documents take the base's stored entries, so its base
    // has them too, and a delta of a driver that writes none has a base without them (#1690
    // B3).
    if base_descriptor.extensions.is_some() != descriptor.extensions.is_some() {
        return Err(delta_base());
    }
    // Rule 3: equal source set, toolchain, config and dependency hashes at C and N.
    if base_descriptor.components != descriptor.components
        || base_descriptor.source_set != descriptor.source_set
        || base_descriptor.decoder_version != descriptor.decoder_version
    {
        return Err(delta_base());
    }
    let captured_pin = store
        .retained_native_pin_for(&base.base_source_revision, &descriptor.source_set.id)
        .map_err(|_| delta_base())?;
    let staged = StagedDeltaBase {
        batch_id: row.batch_id,
        descriptor_sha256: base.base_descriptor_sha256.clone(),
        descriptor: base_descriptor,
        captured_pin,
    };
    staged.write(conn, &row.descriptor_bytes)?;
    stage_base_documents(store, conn, &staged, producer, cancel)?;
    Ok(staged)
}

/// Stages the base's documents of the producer's languages at C, then their base
/// dispositions, for the coverage pass's rule-4 check.
fn stage_base_documents(
    store: &Store,
    conn: &Connection,
    base: &StagedDeltaBase,
    producer: &PinnedProducer,
    cancel: &crate::model::CancelFlag,
) -> Result<()> {
    conn.execute_batch(crate::store::staging::UNIT_BEGIN)?;
    let mut manifest =
        crate::batch_descriptor::SourceManifestHasher::new(&base.descriptor.source_set.id);
    store.with_native_reader(base.captured_pin, |reader| {
        let mut inventory = reader.inventory()?;
        while let Some(document) = inventory.next_document()? {
            check_cancel(cancel)?;
            manifest.push(
                &document.key.language,
                &document.key.path,
                &document.content_hash,
            );
            if !producer.languages.contains(&document.key.language) {
                continue;
            }
            conn.prepare_cached(
                "INSERT INTO base_documents(language,path,content_hash,byte_length) VALUES(?1,?2,?3,?4)",
            )?
            .execute(params![
                document.key.language,
                document.key.path,
                document.content_hash,
                document.byte_length as i64
            ])?;
        }
        Ok(())
    })?;
    // A file missing from the list would count as absent at C (#2005).
    if manifest.finish() != base.descriptor.source_manifest_hash {
        return Err(delta_base());
    }
    store.raw_batch_dispositions(base.batch_id, &mut |language, path, artifact, exclusion| {
        conn.prepare_cached(
            "UPDATE base_documents SET artifact=?3,exclusion=?4 WHERE language=?1 AND path=?2",
        )?
        .execute(params![language, path, artifact, exclusion])?;
        Ok(())
    })?;
    // A covered base document whose accelerator row is missing keeps a recoverable
    // assignment, as retained FULL recovers it: the one capture whose stored proofs name it,
    // else the base's only artifact of its language. Decoding that original verifies it.
    let missing: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM base_documents WHERE artifact IS NULL AND exclusion IS NULL)",
        [],
        |row| row.get(0),
    )?;
    if missing {
        recover_base_assignments(store, conn, base, producer)?;
    }
    conn.execute_batch(crate::store::staging::UNIT_COMMIT)?;
    Ok(())
}

/// Recovers the assignment of each base document that has neither an accelerator row nor an
/// exclusion, from the base's proof inventory, keyed so each lookup is one index search.
fn recover_base_assignments(
    store: &Store,
    conn: &Connection,
    base: &StagedDeltaBase,
    producer: &PinnedProducer,
) -> Result<()> {
    conn.execute_batch(
        "CREATE TEMP TABLE base_proof_documents(language TEXT NOT NULL, path TEXT NOT NULL, artifact INTEGER NOT NULL);
         CREATE INDEX base_proof_document_key ON base_proof_documents(language, path, artifact);",
    )?;
    store.raw_batch_proof_documents(base.batch_id, &mut |language, path, artifact| {
        conn.prepare("INSERT INTO base_proof_documents VALUES(?1,?2,?3)")?
            .execute(params![language, path, artifact])?;
        Ok(())
    })?;
    conn.execute(
        "UPDATE base_documents SET artifact=(SELECT min(p.artifact) FROM base_proof_documents p \
         WHERE p.language=base_documents.language AND p.path=base_documents.path) \
         WHERE artifact IS NULL AND exclusion IS NULL AND (SELECT count(DISTINCT p.artifact) \
         FROM base_proof_documents p WHERE p.language=base_documents.language \
         AND p.path=base_documents.path)=1",
        [],
    )?;
    for language in &producer.languages {
        let mut only = base
            .descriptor
            .artifacts
            .iter()
            .filter(|artifact| artifact.languages.contains(language));
        if let (Some(artifact), None) = (only.next(), only.next()) {
            conn.execute(
                "UPDATE base_documents SET artifact=?2 WHERE language=?1 AND artifact IS NULL \
                 AND exclusion IS NULL AND NOT EXISTS(SELECT 1 FROM base_proof_documents p \
                 WHERE p.language=?1 AND p.path=base_documents.path)",
                params![language, artifact.ordinal],
            )?;
        }
    }
    conn.execute_batch("DROP TABLE base_proof_documents")?;
    Ok(())
}

/// Stages and decodes each base artifact that an inherited document is assigned to, from its
/// stored original. A base artifact keeps its base identity: its proofs name the base artifact
/// and C, and its documents the delta does not inherit are skipped. A base artifact with no
/// inherited document is read only for its skipped documents' presence symbols (#1656).
#[allow(clippy::too_many_arguments)]
pub(crate) fn base_artifact_pass(
    passes: &Passes<'_>,
    store: &Store,
    base: &StagedDeltaBase,
    stage_dir: &Path,
    conn: &Connection,
    native: &mut dyn NativeSource,
    cargo_targets: &scip_raw::CargoTargets,
    counters: &mut BatchCounters,
) -> Result<()> {
    for entry in &base.descriptor.artifacts {
        check_cancel(passes.cancel)?;
        let side = ArtifactSide::base(entry, &base.descriptor);
        let dest = artifact_file(stage_dir, side.ordinal);
        if !stage_base_artifact(conn, side)? {
            // No inherited document is assigned to it: every document it holds is replaced
            // or gone, and a copy must still see the presence its old claims gave (#1656).
            // That read is optional, in memory and within its own allowance, so it never
            // fails the delta: on any failure but cancellation the analysis gives up.
            if !scan_unassigned(passes, store, base, side, conn, cargo_targets)? {
                crate::store::staging::give_up_scan(conn)?;
            }
            continue;
        }
        let (length, sha256) = store.copy_raw_capture(base.batch_id, entry.ordinal, &dest)?;
        if length != entry.byte_length || sha256 != entry.sha256 {
            return Err(delta_base());
        }
        passes.budget.check()?;
        passes.decode(side, &dest, conn, native, cargo_targets, counters)?;
        // Each inherited document takes the base capture's stored sidecar entry, re-decoded
        // under the base identity and charged to the batch's budget (#1690 B3).
        if let Some(extension) = base.descriptor.extension(entry.ordinal) {
            let (sidecar, sha256) = store
                .read_raw_capture_expansions(base.batch_id, entry.ordinal)?
                .ok_or_else(delta_base)?;
            if sidecar.len() as u64 != extension.byte_length
                || sha256 != extension.sha256
                || crate::scip_raw::sha(&sidecar) != sha256
            {
                return Err(delta_base());
            }
            passes.check_extension(side, &dest, &sidecar, conn, native, cargo_targets)?;
        }
    }
    // Every skipped base copy's presence is read, unless the analysis gave up.
    crate::store::staging::scratch_write(conn, || {
        conn.execute(
            "INSERT OR IGNORE INTO scratch.delta_scan_ready VALUES(1)",
            [],
        )?;
        Ok(())
    })?;
    Ok(())
}

/// Reads an unassigned base artifact's old presence within the copy analysis's allowance
/// ([`scan_allowance`](crate::store::staging::scan_allowance)), with counters of its own;
/// `Ok(false)` when it does not finish. Only cancellation and storage faults fail.
fn scan_unassigned(
    passes: &Passes<'_>,
    store: &Store,
    base: &StagedDeltaBase,
    side: ArtifactSide<'_>,
    conn: &Connection,
    cargo_targets: &scip_raw::CargoTargets,
) -> Result<bool> {
    if side.entry.byte_length > crate::store::staging::scan_allowance() {
        return Ok(false);
    }
    let (bytes, sha256) = store.read_raw_capture(base.batch_id, side.entry.ordinal)?;
    if bytes.len() as u64 != side.entry.byte_length || sha256 != side.entry.sha256 {
        return Ok(false);
    }
    let mut own = BatchCounters::default();
    match passes.scan_skipped(side, &bytes, conn, cargo_targets, &mut own) {
        Ok(()) => Ok(true),
        Err(error) if is_cancel(&error) => Err(error),
        Err(error) if error.is::<rusqlite::Error>() || error.is::<std::io::Error>() => Err(error),
        Err(_) => Ok(false),
    }
}

fn is_cancel(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<scip_raw::ScipCaptureError>()
        .is_some_and(|error| matches!(error, scip_raw::ScipCaptureError::Cancelled))
}

/// Adds a base artifact's stage row when an inherited document is assigned to it; returns
/// whether it did.
pub(crate) fn stage_base_artifact(conn: &Connection, side: ArtifactSide<'_>) -> Result<bool> {
    let assigned: i64 = conn.query_row(
        "SELECT COUNT(*) FROM coverage WHERE artifact=?1",
        [side.ordinal],
        |row| row.get(0),
    )?;
    if assigned == 0 {
        return Ok(false);
    }
    conn.execute(
        "INSERT INTO artifacts(ordinal, path, languages, sha256, byte_length, base) VALUES(?1,?2,?3,?4,?5,1)",
        params![
            side.ordinal,
            side.entry.relative_path,
            side.entry.languages_json(),
            side.entry.sha256,
            side.entry.byte_length as i64
        ],
    )?;
    Ok(true)
}
