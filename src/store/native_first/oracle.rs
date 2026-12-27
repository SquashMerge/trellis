//! Independent in-memory FULL comparison for completed and unavailable semantic catch-up stages.
#![cfg(feature = "test-support")]

use super::*;
use crate::semantic_import::RejoinResult;
use crate::{native_ids, semantic_records as sem, store::batch_input::AdmittedBatch};

pub(in crate::store) fn enabled(store: &Store) -> bool {
    store.semantic_test_hooks().full_oracle || TEST_REJOIN_ORACLE_MISMATCH.get()
}

pub(super) fn check(
    store: &Store,
    db: &Connection,
    target: &PendingSemanticTarget,
    selection: &PendingSemanticSelection,
    producer: &sem::Producer,
    admitted: &mut AdmittedBatch,
    cancel: &CancelFlag,
) -> Result<FullRejoin> {
    let work_checkpoint = crate::semantic_import::publication_work_checkpoint();
    let result = (|| -> Result<FullRejoin> {
        check_cancel(cancel)?;
        let mut actual = crate::semantic_import::empty_publication(producer);
        let mut references = sem::ProducerReferenceEvidence::default();
        crate::store::staging::publication::read_documents_with_references(
            admitted.join_parts()?.conn,
            "",
            producer,
            &mut |document, evidence| {
                check_cancel(cancel)?;
                actual.coverage.extend(document.coverage);
                actual.provenance.extend(document.provenance);
                actual.symbols.extend(document.symbols);
                actual
                    .declaration_bindings
                    .extend(document.declaration_bindings);
                actual.references.extend(document.references);
                actual.call_bindings.extend(document.call_bindings);
                actual
                    .type_relationships
                    .extend(document.type_relationships);
                references.references.extend(evidence.references);
                references.regions.extend(evidence.regions);
                Ok(())
            },
        )?;
        // Documents the witnessed stage copies are compared as the publisher writes them.
        let source_set_id = admitted.descriptor().source_set.id.clone();
        let copied = super::copy::copied_documents(admitted.join_parts()?.conn, &source_set_id)?;
        if !copied.is_empty() {
            let destination = super::copy::CopyDestination::read(db, target)?;
            let scope = destination.producer_scope(db, selection.captured_pin, producer)?;
            for document in &copied {
                let (copy, evidence) = super::copy::copied_document(
                    db,
                    target,
                    selection,
                    producer,
                    &scope,
                    store.payload_key_inputs().join_inputs(),
                    document,
                )?;
                actual.coverage.extend(copy.coverage);
                actual.provenance.extend(copy.provenance);
                actual.symbols.extend(copy.symbols);
                actual
                    .declaration_bindings
                    .extend(copy.declaration_bindings);
                actual.references.extend(copy.references);
                actual.call_bindings.extend(copy.call_bindings);
                actual.type_relationships.extend(copy.type_relationships);
                references.references.extend(evidence.references);
                references.regions.extend(evidence.regions);
            }
        }
        let full = full_rejoin(store, db, target, selection, producer, cancel)?;
        check_cancel(cancel)?;
        // The staged rows keep capture-bound `direct`s that the in-memory rejoin, the
        // reader-visible reference, demotes: compare them as the head will read them (#1279).
        semantic_payload::project_publication(
            db,
            &semantic_pin_key(target.pin),
            &semantic_pin_key(selection.captured_pin),
            &mut actual,
        )?;
        if TEST_REJOIN_ORACLE_MISMATCH.get()
            || sorted_publication_rows(&actual)? != sorted_publication_rows(&full.0.publication)?
            || sorted_reference_evidence(&references)? != sorted_reference_evidence(&full.1)?
        {
            return Err(RejoinOracleMismatch.into());
        }
        Ok(full)
    })();
    crate::semantic_import::restore_publication_work(work_checkpoint);
    result
}

/// F2. The committed head's reader-visible rows for `producer` against the independent FULL
/// rejoin: a wrong writer hit, copy, projection or freshness row shows here.
pub(in crate::store) fn check_published(
    db: &Connection,
    published: IndexPin,
    producer: &sem::Producer,
    full: &FullRejoin,
) -> Result<()> {
    let snapshot = read_semantic_tuple(db, &semantic_pin_key(published), None, None, false)?;
    let provenance: Vec<_> = snapshot
        .provenance
        .into_iter()
        .filter(|p| p.producer_id == producer.id)
        .collect();
    let owned: BTreeSet<&str> = provenance.iter().map(|p| p.id.as_str()).collect();
    let actual = sem::SemanticPublication {
        producers: vec![],
        coverage: snapshot
            .coverage
            .into_iter()
            .filter(|c| c.producer_id == producer.id)
            .collect(),
        symbols: snapshot
            .symbols
            .into_iter()
            .filter(|f| owned.contains(f.provenance_id.as_str()))
            .collect(),
        declaration_bindings: snapshot
            .declaration_bindings
            .into_iter()
            .filter(|f| owned.contains(f.provenance_id.as_str()))
            .collect(),
        references: snapshot
            .references
            .into_iter()
            .filter(|f| owned.contains(f.provenance_id.as_str()))
            .collect(),
        call_bindings: snapshot
            .call_bindings
            .into_iter()
            .filter(|f| owned.contains(f.provenance_id.as_str()))
            .collect(),
        type_relationships: snapshot
            .type_relationships
            .into_iter()
            .filter(|f| owned.contains(f.provenance_id.as_str()))
            .collect(),
        provenance: provenance.clone(),
    };
    let key = semantic_pin_key(published);
    let references =
        super::super::semantic_display::selected_reference_evidence(db, &key, &producer.id)?;
    if sorted_publication_rows(&actual)?[1..] != sorted_publication_rows(&full.0.publication)?[1..]
        || sorted_reference_evidence(&references)? != sorted_reference_evidence(&full.1)?
    {
        return Err(RejoinOracleMismatch.into());
    }
    for language in full.0.report["languages"].as_array().into_iter().flatten() {
        let name = language["language"]
            .as_str()
            .context("missing FULL language")?;
        let has_gap: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM revision_documents d \
             JOIN native_version_capability_gaps g ON g.vid=d.vid AND g.kind='reference' \
             WHERE d.revision_id=?1 AND d.language=?2)",
            params![key, name],
            |row| row.get(0),
        )?;
        if !has_gap {
            continue;
        }
        let counts: [i64; 5] = db.query_row(
            "SELECT COALESCE(sum(json_extract(p.tally,'$.counts[0]')),0), \
                    COALESCE(sum(json_extract(p.tally,'$.counts[1]')),0), \
                    COALESCE(sum(json_extract(p.tally,'$.counts[2]')),0), \
                    COALESCE(sum(json_extract(p.tally,'$.counts[3]')),0), \
                    COALESCE(sum(json_extract(p.tally,'$.counts[4]')),0) \
             FROM semantic_coverage c JOIN semantic_payloads p ON p.payload_id=c.payload_id \
             WHERE c.revision_id=?1 AND c.producer_id=?2 AND c.language=?3",
            params![key, producer.id, name],
            |r| Ok([r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?]),
        )?;
        for (index, field) in [
            "requested",
            "matched",
            "skipped",
            "ambiguous",
            "unsupported",
        ]
        .into_iter()
        .enumerate()
        {
            if language[field].as_i64() != Some(counts[index]) {
                return Err(anyhow::Error::new(RejoinOracleMismatch).context(format!(
                    "{name} reference settlement {field}: published {}, FULL {}",
                    counts[index], language[field]
                )));
            }
        }
    }
    Ok(())
}

fn sorted_reference_evidence(
    evidence: &sem::ProducerReferenceEvidence,
) -> Result<[Vec<Vec<u8>>; 2]> {
    fn rows<T: serde::Serialize>(values: &[T]) -> Result<Vec<Vec<u8>>> {
        let mut rows = values
            .iter()
            .map(serde_json::to_vec)
            .collect::<serde_json::Result<Vec<_>>>()?;
        rows.sort_unstable();
        Ok(rows)
    }
    Ok([rows(&evidence.references)?, rows(&evidence.regions)?])
}

/// F3. A writer hit names a stored payload instead of writing rows; the rows the manifest
/// row now reads must equal the settled document it replaced.
pub(in crate::store) struct PayloadHit {
    pub publication: sem::SemanticPublication,
    pub captured: String,
    pub references: sem::ProducerReferenceEvidence,
    pub settlement: Option<String>,
}

pub(in crate::store) fn check_hit(
    db: &Connection,
    key: &str,
    tuple: i64,
    coverage: &sem::Coverage,
    hit: &PayloadHit,
) -> Result<()> {
    let publication = &hit.publication;
    let owns = semantic_payload::owned_provenance(coverage, publication);
    let mine = |id: &str| owns.contains(id);
    let mut settled = sem::SemanticPublication {
        producers: vec![],
        coverage: vec![coverage.clone()],
        provenance: publication
            .provenance
            .iter()
            .filter(|p| mine(&p.id) && p.producer_id == coverage.producer_id)
            .cloned()
            .collect(),
        symbols: publication
            .symbols
            .iter()
            .filter(|f| mine(&f.provenance_id))
            .cloned()
            .collect(),
        declaration_bindings: publication
            .declaration_bindings
            .iter()
            .filter(|f| mine(&f.provenance_id))
            .cloned()
            .collect(),
        references: publication
            .references
            .iter()
            .filter(|f| mine(&f.provenance_id))
            .cloned()
            .collect(),
        call_bindings: publication
            .call_bindings
            .iter()
            .filter(|f| mine(&f.provenance_id))
            .cloned()
            .collect(),
        type_relationships: publication
            .type_relationships
            .iter()
            .filter(|f| mine(&f.provenance_id))
            .cloned()
            .collect(),
    };
    // The settled rows keep capture-bound `direct`s; the read applies the demotion (#1279).
    semantic_payload::project_publication(db, key, &hit.captured, &mut settled)?;
    let source_set: String = db.query_row(
        "SELECT source_set_id FROM native_revisions WHERE id=?1",
        [key],
        |r| r.get(0),
    )?;
    let read = read_semantic_tuple_with_reasons(
        db,
        key,
        Some(tuple),
        None,
        true,
        None,
        true,
        source_set,
        None,
    )?;
    let actual = sem::SemanticPublication {
        producers: vec![],
        coverage: read.coverage,
        provenance: read.provenance,
        symbols: read.symbols,
        declaration_bindings: read.declaration_bindings,
        references: read.references,
        call_bindings: read.call_bindings,
        type_relationships: read.type_relationships,
    };
    let references = semantic_payload::project_payload(
        db,
        key,
        tuple,
        semantic_payload::FreshnessSource::Stored,
    )?
    .reference_evidence(true)?;
    let tally: Option<String> = db.query_row(
        "SELECT p.tally FROM semantic_coverage c JOIN semantic_payloads p ON p.payload_id=c.payload_id WHERE c.tuple_id=?1",
        [tuple], |row| row.get(0),
    )?;
    if sorted_publication_rows(&actual)? != sorted_publication_rows(&settled)?
        || sorted_reference_evidence(&references)? != sorted_reference_evidence(&hit.references)?
        || hit
            .settlement
            .as_ref()
            .is_some_and(|expected| tally.as_ref() != Some(expected))
    {
        return Err(RejoinOracleMismatch.into());
    }
    Ok(())
}

/// An S that ended unavailable for `producer` is a mismatch whenever the independent FULL
/// rejoin of the same selection succeeds (#826): S must equal FULL, so it may not fail
/// where FULL publishes evidence.
pub(super) fn check_unavailable(
    store: &Store,
    db: &Connection,
    target: &PendingSemanticTarget,
    selection: &PendingSemanticSelection,
    producer: &sem::Producer,
    cancel: &CancelFlag,
) -> Result<()> {
    let work_checkpoint = crate::semantic_import::publication_work_checkpoint();
    let full = full_rejoin(store, db, target, selection, producer, cancel);
    crate::semantic_import::restore_publication_work(work_checkpoint);
    check_cancel(cancel)?;
    match full {
        Ok(_) => Err(RejoinOracleMismatch.into()),
        Err(_) => Ok(()),
    }
}

/// The independent, in-memory FULL rejoin of `selection` at the pending target.
fn full_rejoin(
    store: &Store,
    db: &Connection,
    target: &PendingSemanticTarget,
    selection: &PendingSemanticSelection,
    producer: &sem::Producer,
    cancel: &CancelFlag,
) -> Result<FullRejoin> {
    let destination_read = ReadRevision::new(target.pin, semantic_pin_key(target.pin));
    let selected = store.selected_raw_input_results_from_db(
        db,
        &destination_read,
        target.pin,
        false,
        false,
    )?;
    let (selected_producer, _, raw) = selected
        .into_iter()
        .find(|(selected_producer, _, _)| selected_producer.id == selection.producer_id)
        .context("FULL oracle selected producer missing")?;
    let raw = raw?;
    ensure!(
        selected_producer == *producer
            && raw.producer == *producer
            && raw.batch_id == selection.batch_id
            && raw.captured_pin == selection.captured_pin,
        "FULL oracle selected input differs from pending selection"
    );
    let (destination_native, destination_sources) =
        store.retained_native_snapshot_from_db(db, &destination_read, None)?;
    ensure!(
        destination_native.revision.id == target.native_revision_id,
        "FULL oracle destination identity mismatch"
    );
    let Authenticated {
        captured_native,
        captured_sources,
        captured,
        inventory,
        attested,
    } = authenticated(store, db, &raw, cancel)?;
    ensure!(
        attested.matches(producer),
        "FULL oracle producer descriptor mismatch"
    );
    let mut basis = BTreeMap::new();
    for document in &captured_native.revision.documents {
        check_cancel(cancel)?;
        let language: sem::Language =
            serde_json::from_value(serde_json::json!(document.key.language))?;
        if producer.languages.contains(&language) {
            basis.insert(
                document.key.clone(),
                sem::SemanticBasis {
                    producer_id: producer.id.clone(),
                    producer_version: producer.version.clone(),
                    producer_hash: producer.executable_hash.clone(),
                    artifact_hash: raw.artifact_hash_for(&document.key).to_owned(),
                    language,
                    source_set_id: document.key.source_set_id.clone(),
                    revision_id: captured_native.revision.id.clone(),
                    source_manifest_hash: inventory.source_manifest_hash.clone(),
                    toolchain_hash: captured_native.revision.toolchain_hash.clone(),
                    config_hash: captured_native.revision.config_hash.clone(),
                    dependency_hash: captured_native.revision.dependency_hash.clone(),
                    lookup_dependencies: vec![],
                },
            );
        }
    }
    let covered = if raw.descriptor.completion == crate::scip_raw::Completion::Complete {
        captured_native
            .revision
            .documents
            .iter()
            .filter(|d| {
                raw.documents
                    .contains_key(&(d.key.language.clone(), d.key.path.clone()))
            })
            .map(|d| d.key.clone())
            .collect()
    } else {
        BTreeSet::new()
    };
    let full = RejoinResult::from_covered_inventory(
        &inventory,
        &captured_native,
        &captured_sources,
        &destination_native,
        &destination_sources,
        producer.clone(),
        &basis,
        match producer.position_encoding {
            sem::PositionEncoding::Utf8 => 1,
            sem::PositionEncoding::Utf16 => 2,
            sem::PositionEncoding::UnicodeScalar => 3,
        },
        &covered,
        raw.descriptor.single_project(),
    )?;
    crate::semantic_evidence::validate_evidence_with_attested_batch(
        &full.0.publication,
        &destination_native,
        &captured,
        &raw,
        &inventory,
        &attested,
        &full.1,
    )?;
    Ok(full)
}

/// A selected batch re-authenticated against its retained captured revision.
struct Authenticated {
    captured_native: crate::native_records::Artifact,
    captured_sources: BTreeMap<crate::native_records::DocumentKey, Vec<u8>>,
    captured: sem::CapturedComponents,
    /// Its claims re-derived from the retained binary with the pinned decoder (#1248 PR 3).
    inventory: crate::scip_raw::CapturedScipInventory,
    attested: AttestedProfileProducer,
}

fn authenticated(
    store: &Store,
    db: &Connection,
    raw: &SelectedRawBatch,
    cancel: &CancelFlag,
) -> Result<Authenticated> {
    let captured_read = ReadRevision::new(raw.captured_pin, semantic_pin_key(raw.captured_pin));
    let (captured_native, captured_sources) =
        store.retained_native_snapshot_from_db(db, &captured_read, None)?;
    let (toolchain, config, dependencies) =
        store.retained_native_components_from_db(db, &captured_read)?;
    let mut inventory = decoded_selected_inventory(raw);
    let captured = sem::CapturedComponents {
        producer_executables: BTreeMap::new(),
        artifacts: captured_artifacts(raw),
        sources: captured_sources.clone(),
        captured_revision: captured_native.revision.clone(),
        native_toolchain: toolchain.clone(),
        native_config: config.clone(),
        native_dependencies: dependencies.clone(),
        requested_producers: vec![raw.producer.clone()],
        toolchain: native_ids::canonical(&toolchain),
        config: native_ids::canonical(&serde_json::json!(config)),
        dependency: native_ids::canonical(&serde_json::json!(dependencies)),
        native_extraction_components: BTreeMap::new(),
    };
    let attested = authenticate_stored_batch(
        raw,
        &mut inventory,
        &captured,
        &captured_native,
        &captured_sources,
        store,
        cancel,
    )?;
    Ok(Authenticated {
        captured_native,
        captured_sources,
        captured,
        inventory,
        attested,
    })
}

impl Store {
    /// The claims of each batch selected at `pin`, in producer order: their envelopes are not
    /// stored (#1248 PR 3), so they are re-derived from the retained binary with the pinned
    /// decoder, and must name exactly the stored proofs.
    pub fn selected_raw_claims_at(
        &self,
        pin: IndexPin,
    ) -> Result<Vec<Vec<crate::scip_raw::CapturedClaim>>> {
        self.native_at(pin, |db, selected| {
            let cancel = CancelFlag::default();
            self.selected_raw_input_results_from_db(db, selected, pin, false, false)?
                .into_iter()
                .map(|(_, _, raw)| Ok(authenticated(self, db, &raw?, &cancel)?.inventory.claims))
                .collect()
        })
    }
}
