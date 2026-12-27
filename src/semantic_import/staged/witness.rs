//! Bounded original-source reconstruction for the common settlement.
use super::*;
use crate::store::native_first::witness::{CoverageInput, OriginalRow, OriginalSourceWitness};
use crate::store::staging::WitnessFallback;

pub(super) struct Prepared {
    pub facts: super::super::join::SettledFacts,
    pub destination: super::super::join::SettledFacts,
    pub reservation: Reservation,
    pub regions: Vec<semantic::ReferenceRegionProof>,
}

fn fallback<T>(why: &'static str) -> Result<T> {
    Err(WitnessFallback(why).into())
}

pub(super) fn check_complete(join: &StagedJoin<'_>) -> Result<()> {
    if !exists(
        join.conn(),
        "SELECT 1 FROM witness_state WHERE singleton=1 AND internal_symbols_complete=1",
        &[],
    )? {
        return fallback("incomplete original internal symbol scope");
    }
    if exists(join.conn(), "SELECT 1 FROM claims LIMIT 1", &[])? {
        return fallback("canonical claims in witnessed settlement");
    }
    if exists(
        join.conn(),
        "SELECT 1 FROM source_witnesses WHERE complete<>1 LIMIT 1",
        &[],
    )? {
        return fallback("incomplete original source witness");
    }
    if exists(
        join.conn(),
        "SELECT 1 FROM nat_docs d WHERE d.rev=?1 AND EXISTS (SELECT 1 FROM sources s WHERE s.language=d.language AND s.path=d.path) AND NOT EXISTS \
         (SELECT 1 FROM sources s JOIN source_witnesses w ON w.source_ord=s.ord \
          WHERE s.language=d.language AND s.path=d.path AND w.complete=1) LIMIT 1",
        &[&join.destination.rev],
    )? {
        return fallback("current document lacks original source decision");
    }
    crate::store::staging::check_proof_identity_closure(join.conn())?;
    Ok(())
}

fn header(
    join: &StagedJoin<'_>,
    doc: &native::DocumentKey,
) -> Result<(String, String, Reservation)> {
    let found: Option<(String,i64)> = join.conn().prepare_cached("SELECT w.decision,length(CAST(w.body AS BLOB)) FROM source_witnesses w JOIN sources s ON s.ord=w.source_ord \
         WHERE s.language=?1 AND s.path=?2 AND w.complete=1")?.query_row( params![doc.language,doc.path],
        |r| Ok((r.get(0)?,r.get(1)?))).optional()?;
    let Some((decision, bytes)) = found else {
        return fallback("missing complete source witness");
    };
    let reservation = join.ctx.live.reserve(
        u64::try_from(bytes)?
            .checked_mul(8)
            .and_then(|v| v.checked_add(1024))
            .ok_or_else(|| ScipCaptureError::LimitExceeded("unit expansion".into()))?,
    )?;
    let body = join
        .conn()
        .prepare_cached(
            "SELECT w.body FROM source_witnesses w JOIN sources s ON s.ord=w.source_ord \
         WHERE s.language=?1 AND s.path=?2",
        )?
        .query_row(params![doc.language, doc.path], |r| r.get(0))?;
    Ok((decision, body, reservation))
}

pub(super) fn document_flags(
    join: &StagedJoin<'_>,
    doc: &native::DocumentKey,
) -> Result<(DocFlags, Option<String>)> {
    if !exists(
        join.conn(),
        "SELECT 1 FROM sources WHERE language=?1 AND path=?2",
        &[&doc.language, &doc.path],
    )? {
        return Ok((DocFlags::default(), None));
    }
    let (decision, body, _reservation) = header(join, doc)?;
    let claims: i64 = join
        .conn()
        .prepare_cached(
            // Each arm of `proof_identities` by its own source index: SQLite cannot push the
            // source join into the compound view and scanned every staged proof per document.
            "SELECT (SELECT COUNT(*) FROM sources s JOIN claims c ON c.source_ord=s.ord \
             WHERE s.language=?1 AND s.path=?2 AND c.record_kind NOT IN ('symbolInformation','useExtension','generatedUse')) + \
             (SELECT COUNT(*) FROM sources s JOIN witness_proofs w ON w.source_ord=s.ord \
             WHERE s.language=?1 AND s.path=?2 AND w.record_kind NOT IN ('symbolInformation','useExtension','generatedUse'))",
        )?
        .query_row(params![doc.language, doc.path], |r| r.get(0))?;
    let mut flags = DocFlags {
        claims: u64::try_from(claims)?,
        ..DocFlags::default()
    };
    if decision == "reused" {
        let witness: OriginalSourceWitness = serde_json::from_str(&body)?;
        if witness.document != *doc || witness.captured_version != witness.current_version {
            return fallback("source version witness differs");
        }
        let (_, current) = join
            .destination
            .doc_row(doc)?
            .context("missing witnessed current document")?;
        if current.content_hash != witness.source_hash
            || current.content_hash != witness.current_version.content_hash
        {
            return fallback("source hash witness differs");
        }
        if witness.reasons.as_ref().is_some_and(|r| r.omitted) {
            return fallback("original source omitted a dependent association");
        }
        flags.requested = witness.requested;
        flags.failed = witness.state == semantic::CoverageState::Failed;
        flags.eligible = witness.selected && !flags.failed;
        flags.capped = witness
            .capped
            .and_then(crate::scip_raw::DocumentCap::from_code);
        if let Some(r) = witness.reasons {
            flags.gaps = [
                r.macro_invocation,
                r.attribute_item,
                r.macro_definition,
                r.other,
            ];
            flags.unsupported = r.native_gaps() > 0;
            flags.unsupported_claims = r.native_gaps();
        }
        let excluded = if !witness.requested {
            Some("notRequested".to_owned())
        } else if let Some(exclusion) = &witness.exclusion {
            // The same raw exclusion FULL reads, so a failed exclusion keeps its diagnostic.
            Some(exclusion.clone())
        } else if witness.state == semantic::CoverageState::Omitted {
            Some("unsupported".to_owned())
        } else {
            None
        };
        Ok((flags, excluded))
    } else {
        let input: CoverageInput = serde_json::from_str(&body)?;
        if input.document != *doc {
            return fallback("factless source decision differs");
        }
        let (_, current) = join
            .destination
            .doc_row(doc)?
            .context("missing factless current document")?;
        if current.content_hash != input.current.content_hash {
            return fallback("factless source selected version differs");
        }
        flags.requested = input.requested;
        // A document the batch never requested stays notRequested even when its bytes changed,
        // as FULL reports it; only requested documents fail on unmeasurable captured anchors.
        flags.failed = input.requested
            && (decision == "changedBytes" || input.exclusion.as_deref() == Some("failed"));
        Ok((flags, input.exclusion))
    }
}

fn join_row(row: crate::store::native_first::witness::OriginalJoin) -> semantic::Join {
    semantic::Join {
        anchor: semantic::MeasuredAnchor {
            document: row.document,
            revision_id: row.revision_id,
            content_hash: row.content_hash,
            range: row.range,
            kind: row.kind,
        },
        status: row.status,
        candidate_ids: Vec::new(),
        diagnostic: row.diagnostic,
    }
}

pub(super) fn prepare(join: &StagedJoin<'_>, doc: &native::DocumentKey) -> Result<Prepared> {
    let (decision, body, _header_reservation) = header(join, doc)?;
    if decision != "reused" {
        return fallback("nonreusable source entered fact settlement");
    }
    let witness: OriginalSourceWitness = serde_json::from_str(&body)?;
    let source_ord: i64 = join
        .conn()
        .prepare_cached("SELECT ord FROM sources WHERE language=?1 AND path=?2")?
        .query_row(params![doc.language, doc.path], |r| r.get(0))?;
    // Each event is admitted at the typed per-event decode bound before it is decoded, then
    // keeps only the owned bytes of what it becomes, as FULL's `sizes` visitors count its rows
    // (#865). The claim map and the destination copy are admitted at their measured size before
    // they are built. A whole-document bound of three decode bounds (#826) denied a large
    // call-sensitive dependent that FULL settles within the same live budget.
    let mut reservation = join.ctx.live.reserve(0)?;
    let captured_id = join.captured_id().to_owned();
    let document_bytes = sizes::document(doc)?;
    let mut symbol_order = Vec::new();
    let mut declaration_order = Vec::new();
    let mut call_order = Vec::new();
    let mut symbols = BTreeMap::<i64, semantic::Symbol>::new();
    let mut declarations = BTreeMap::<i64, semantic::DeclarationBinding>::new();
    let mut references = BTreeMap::<String, semantic::Reference>::new();
    let mut producer_references = Vec::new();
    let mut regions = Vec::new();
    let mut calls = BTreeMap::<i64, semantic::CallBinding>::new();
    let mut provenance = BTreeMap::new();
    let mut bases = BTreeMap::<i64, semantic::SemanticBasis>::new();
    let mut relationships = Vec::new();
    let mut coverage = None;
    let mut statement = join.conn().prepare_cached(
        "SELECT ordinal,body FROM original_associations WHERE source_ord=?1 ORDER BY ordinal",
    )?;
    let mut rows = statement.query([source_ord])?;
    let mut expected = 0i64;
    while let Some(row) = rows.next()? {
        join.ctx.check_cancel()?;
        join.ctx.charge(1)?;
        let ordinal: i64 = row.get(0)?;
        anyhow::ensure!(
            ordinal == expected,
            "original association event ordinal gap"
        );
        expected += 1;
        // SQLite's borrowed text: the event is admitted before anything of it is allocated.
        let (scratch, event) = admit_event(&join.ctx.live, row.get_ref(1)?.as_str()?)?;
        reservation.grow(retained_bytes(
            &event,
            document_bytes,
            &captured_id,
            scratch.bytes(),
        )?)?;
        drop(scratch);
        match event {
            OriginalRow::Coverage(row) => {
                anyhow::ensure!(
                    coverage.replace(row).is_none(),
                    "duplicate original coverage"
                );
            }
            OriginalRow::CoverageRole {
                observed,
                ordinal,
                role,
            } => {
                let row = coverage.as_mut().context("coverage child before parent")?;
                let roles = if observed {
                    &mut row.observed_roles
                } else {
                    &mut row.supported_roles
                };
                append(&mut reservation, roles, ordinal, role)?;
            }
            OriginalRow::Basis(row) => {
                let id = row.basis_id;
                let value = semantic::SemanticBasis {
                    producer_id: row.producer_id,
                    producer_version: row.producer_version,
                    producer_hash: row.producer_hash,
                    artifact_hash: row.artifact_hash,
                    language: row.language,
                    source_set_id: row.source_set_id,
                    revision_id: row.revision_id,
                    source_manifest_hash: row.source_manifest_hash,
                    toolchain_hash: row.toolchain_hash,
                    config_hash: row.config_hash,
                    dependency_hash: row.dependency_hash,
                    lookup_dependencies: Vec::new(),
                };
                anyhow::ensure!(
                    bases.insert(id, value).is_none(),
                    "duplicate original basis"
                );
            }
            OriginalRow::BasisLookupDependency {
                basis_id,
                ordinal,
                key,
            } => append(
                &mut reservation,
                &mut bases
                    .get_mut(&basis_id)
                    .context("missing original basis")?
                    .lookup_dependencies,
                ordinal,
                key,
            )?,
            OriginalRow::Provenance(row) => {
                anyhow::ensure!(
                    provenance.insert(row.id.clone(), row).is_none(),
                    "duplicate original provenance"
                );
            }
            OriginalRow::Symbol(row) => {
                append(&mut reservation, &mut symbol_order, row.ordinal, row.row_id)?;
                anyhow::ensure!(
                    symbols
                        .insert(
                            row.row_id,
                            semantic::Symbol {
                                key: row.key,
                                display_name: row.display_name,
                                declarations: Vec::new(),
                                provenance_id: row.provenance_id
                            }
                        )
                        .is_none(),
                    "duplicate original symbol"
                );
            }
            OriginalRow::SymbolTarget {
                row_id,
                ordinal,
                target,
            } => append(
                &mut reservation,
                &mut symbols
                    .get_mut(&row_id)
                    .context("missing original symbol")?
                    .declarations,
                ordinal,
                target,
            )?,
            OriginalRow::DeclarationBinding(row) => {
                append(
                    &mut reservation,
                    &mut declaration_order,
                    row.ordinal,
                    row.row_id,
                )?;
                anyhow::ensure!(
                    declarations
                        .insert(
                            row.row_id,
                            semantic::DeclarationBinding {
                                syntax_id: row.syntax_id,
                                symbols: Vec::new(),
                                join: join_row(row.join),
                                provenance_id: row.provenance_id
                            }
                        )
                        .is_none(),
                    "duplicate original binding"
                );
            }
            OriginalRow::DeclarationSymbol {
                row_id,
                ordinal,
                key,
            } => append(
                &mut reservation,
                &mut declarations
                    .get_mut(&row_id)
                    .context("missing original binding")?
                    .symbols,
                ordinal,
                key,
            )?,
            OriginalRow::DeclarationCandidate {
                row_id,
                ordinal,
                id,
            } => append(
                &mut reservation,
                &mut declarations
                    .get_mut(&row_id)
                    .context("missing original binding")?
                    .join
                    .candidate_ids,
                ordinal,
                id,
            )?,
            OriginalRow::Reference(row) => {
                let id = row.id.clone();
                anyhow::ensure!(
                    references
                        .insert(
                            id,
                            semantic::Reference {
                                id: row.id,
                                owner_syntax_id: row.owner_syntax_id,
                                ordinal: usize::try_from(row.ordinal)?,
                                document: doc.clone(),
                                revision_id: join.captured_id().to_owned(),
                                range: row.range,
                                spelling: row.spelling,
                                lookup_key: row.lookup_key,
                                site: row.site,
                                roles: Vec::new(),
                                resolution: row.resolution,
                                declared_target: row.declared_target,
                                candidates: Vec::new(),
                                provenance_id: row.provenance_id,
                                syntax: row.syntax,
                            }
                        )
                        .is_none(),
                    "duplicate original reference"
                );
            }
            OriginalRow::ProducerReference(row) => producer_references.push(row),
            OriginalRow::ReferenceRegion(row) => regions.push(row),
            OriginalRow::ReferenceRole {
                reference_id,
                ordinal,
                role,
            } => append(
                &mut reservation,
                &mut references
                    .get_mut(&reference_id)
                    .context("missing original reference")?
                    .roles,
                ordinal,
                role,
            )?,
            OriginalRow::ReferenceCandidate {
                reference_id,
                ordinal,
                target,
            } => append(
                &mut reservation,
                &mut references
                    .get_mut(&reference_id)
                    .context("missing original reference")?
                    .candidates,
                ordinal,
                target,
            )?,
            OriginalRow::CallBinding(row) => {
                append(&mut reservation, &mut call_order, row.ordinal, row.row_id)?;
                anyhow::ensure!(
                    calls
                        .insert(
                            row.row_id,
                            semantic::CallBinding {
                                call_id: row.call_id,
                                join: join_row(row.join),
                                resolution: row.resolution,
                                declared_target: row.declared_target,
                                candidates: Vec::new(),
                                dispatch: row.dispatch,
                                possible_dispatch: Vec::new(),
                                possible_dispatch_complete: row.possible_dispatch_complete,
                                stale_target: row.stale_target,
                                provenance_id: row.provenance_id
                            }
                        )
                        .is_none(),
                    "duplicate original call"
                );
            }
            OriginalRow::CallJoinCandidate {
                row_id,
                ordinal,
                id,
            } => append(
                &mut reservation,
                &mut calls
                    .get_mut(&row_id)
                    .context("missing original call")?
                    .join
                    .candidate_ids,
                ordinal,
                id,
            )?,
            OriginalRow::CallCandidate {
                row_id,
                ordinal,
                target,
            } => append(
                &mut reservation,
                &mut calls
                    .get_mut(&row_id)
                    .context("missing original call")?
                    .candidates,
                ordinal,
                target,
            )?,
            OriginalRow::CallDispatch {
                row_id,
                ordinal,
                target,
            } => append(
                &mut reservation,
                &mut calls
                    .get_mut(&row_id)
                    .context("missing original call")?
                    .possible_dispatch,
                ordinal,
                target,
            )?,
            OriginalRow::TypeRelationship { ordinal, row } => {
                append(&mut reservation, &mut relationships, ordinal, row)?
            }
        }
    }
    let coverage = coverage.ok_or(WitnessFallback("original source has no coverage"))?;
    if coverage.document_path != doc.path
        || coverage.source_set_id != doc.source_set_id
        || coverage.producer_id != join.producer.id
        || coverage.revision_id != join.captured_id()
        || witness.captured_version != witness.current_version
    {
        return fallback("original source tuple identity differs");
    }
    let mut claimed = BTreeSet::new();
    let mut raw_for = |id: &str, reservation: &mut Reservation| -> Result<String> {
        let p = provenance
            .get(id)
            .context("original fact has no provenance")?;
        let basis = bases
            .get(&p.basis_id)
            .context("original provenance has no basis")?;
        if p.content_hash != witness.source_hash
            || basis.revision_id != join.captured_id()
            || basis.producer_id != join.producer.id
            || basis.source_manifest_hash != join.descriptor.source_manifest_hash
        {
            return fallback("original proof authority differs");
        }
        let derived = &p.derived_from;
        let kind = serde_json::to_value(derived.record_kind)?;
        let kind = kind.as_str().context("invalid original record kind")?;
        let (raw, _) =
            join.filtered
                .proof_identity(&derived.provenance_id, kind, &derived.fact_digest)?;
        anyhow::ensure!(
            raw.language == doc.language
                && raw.path == doc.path
                && raw.artifact_hash == basis.artifact_hash,
            "original proof document differs"
        );
        let capture = join
            .ctx
            .proof_row(&derived.provenance_id)?
            .context("original proof has no staged identity")?
            .capture_id;
        anyhow::ensure!(
            capture == Some(p.capture_id),
            "original proof capture differs"
        );
        reservation.grow(sizes::sum(&[
            sizes::text(&derived.provenance_id),
            sizes::map_entries::<String, ()>(1)?,
            sizes::text(id),
        ])?)?;
        claimed.insert(id.to_owned());
        Ok(derived.provenance_id.clone())
    };
    let mut facts = super::super::join::SettledFacts::default();
    for row in producer_references {
        if row.matched_claims != 1 {
            return fallback("producer reference has other captured claimants");
        }
        let raw = raw_for(&row.provenance_id, &mut reservation)?;
        anyhow::ensure!(
            row.derived_from.provenance_id == raw
                && row.proof_form()
                && provenance[&row.provenance_id].derived_from == row.derived_from
                && row.document == *doc
                && row.revision_id == captured_id
                && row.content_hash == witness.source_hash
                && !row.roles.contains(&semantic::Role::Call),
            "original producer reference does not close over its occurrence"
        );
        anyhow::ensure!(
            facts
                .producer_uses
                .insert(raw, super::super::join::ProducerUse::Reference(row))
                .is_none(),
            "duplicate original producer reference"
        );
    }
    // The ordered rows move out of their decoded maps into these vectors, allocated once at
    // their exact final capacity after it is admitted: no push below reallocates.
    reservation.grow(sizes::sum(&[
        sizes::slots::<semantic::Symbol>(symbol_order.len())?,
        sizes::slots::<semantic::DeclarationBinding>(declaration_order.len())?,
        sizes::slots::<semantic::Reference>(references.len())?,
        sizes::slots::<semantic::CallBinding>(call_order.len())?,
        sizes::slots::<semantic::TypeRelationship>(relationships.len())?,
    ])?)?;
    facts.symbols.reserve_exact(symbol_order.len());
    facts
        .declaration_bindings
        .reserve_exact(declaration_order.len());
    facts.references.reserve_exact(references.len());
    facts.call_bindings.reserve_exact(call_order.len());
    facts.type_relationships.reserve_exact(relationships.len());
    for id in symbol_order {
        let mut row = symbols.remove(&id).context("missing ordered symbol")?;
        row.provenance_id = raw_for(&row.provenance_id, &mut reservation)?;
        facts.symbols.push(row);
    }
    for id in declaration_order {
        let mut row = declarations
            .remove(&id)
            .context("missing ordered declaration")?;
        row.provenance_id = raw_for(&row.provenance_id, &mut reservation)?;
        facts.declaration_bindings.push(row);
    }
    for mut row in references.into_values() {
        row.provenance_id = raw_for(&row.provenance_id, &mut reservation)?;
        reservation.grow(claim_bytes(&row)?)?;
        if facts
            .reference_claims
            .insert(row.provenance_id.clone(), row.clone())
            .is_some()
        {
            return fallback("multiple original references for one raw proof");
        }
        facts.references.push(row);
    }
    for id in call_order {
        let mut row = calls.remove(&id).context("missing ordered call")?;
        row.provenance_id = raw_for(&row.provenance_id, &mut reservation)?;
        if !facts.reference_claims.contains_key(&row.provenance_id) {
            let anchor = &row.join.anchor;
            let mut matches = facts.references.iter().filter(|reference| {
                reference.roles.contains(&semantic::Role::Call)
                    && (reference.range == anchor.range
                        || (anchor.kind == semantic::JoinKind::Invocation
                            && anchor.range.start <= reference.range.start
                            && reference.range.end <= anchor.range.end))
            });
            let Some(reference) = matches.next() else {
                return fallback("missing original fused call reference");
            };
            if matches.next().is_some() {
                return fallback("ambiguous original fused call reference");
            }
            reservation.grow(sizes::sum(&[
                claim_bytes(reference)?,
                sizes::map_entries::<String, ()>(2)?,
                sizes::text(&reference.provenance_id),
                sizes::text(&row.provenance_id),
            ])?)?;
            let mut reference = reference.clone();
            facts.fused_calls.insert(reference.provenance_id.clone());
            facts.fused_calls.insert(row.provenance_id.clone());
            reference.provenance_id = row.provenance_id.clone();
            facts
                .reference_claims
                .insert(row.provenance_id.clone(), reference);
        }
        facts.call_bindings.push(row);
    }
    for mut row in relationships {
        row.provenance_id = raw_for(&row.provenance_id, &mut reservation)?;
        facts.type_relationships.push(row);
    }
    for (id, p) in &provenance {
        if claimed.contains(id) {
            continue;
        }
        if p.evidence_kind != semantic::EvidenceKind::SemanticReference {
            return fallback("missing original proof association");
        }
        let basis = bases
            .get(&p.basis_id)
            .context("original fused proof has no basis")?;
        let derived = &p.derived_from;
        let kind = serde_json::to_value(derived.record_kind)?;
        let (raw, _) = join.filtered.proof_identity(
            &derived.provenance_id,
            kind.as_str().context("invalid original kind")?,
            &derived.fact_digest,
        )?;
        if p.content_hash != witness.source_hash
            || basis.revision_id != join.captured_id()
            || basis.producer_id != join.producer.id
            || raw.language != doc.language
            || raw.path != doc.path
            || raw.artifact_hash != basis.artifact_hash
        {
            return fallback("original fused proof authority differs");
        }
        let capture = join
            .ctx
            .proof_row(&derived.provenance_id)?
            .context("original proof has no staged identity")?
            .capture_id;
        anyhow::ensure!(
            capture == Some(p.capture_id),
            "original fused proof capture differs"
        );
        reservation.grow(sizes::sum(&[
            sizes::map_entries::<String, ()>(1)?,
            sizes::text(&derived.provenance_id),
        ])?)?;
        facts.fused_proofs.insert(derived.provenance_id.clone());
    }
    if coverage
        .reasons
        .as_ref()
        .is_some_and(|r| r.captured_diagnostics)
    {
        reservation.grow(sizes::sum(&[
            sizes::map_entries::<native::DocumentKey, BTreeSet<String>>(1)?,
            document_bytes,
        ])?)?;
        facts.diagnostics.insert(doc.clone(), BTreeSet::new());
    }
    // The destination copy, then the destination revision ID each re-keyed row takes in place
    // of its captured one (the captured string is not released: conservative).
    let rekeyed = facts.declaration_bindings.len()
        + facts.references.len()
        + facts.reference_claims.len()
        + facts.call_bindings.len()
        + facts.producer_uses.len();
    reservation.grow(sizes::sum(&[
        sizes::joined_facts(&facts)?,
        (rekeyed as u64)
            .checked_mul(sizes::text(join.destination_id()))
            .ok_or_else(|| ScipCaptureError::LimitExceeded("unit expansion".into()))?,
    ])?)?;
    let mut destination = facts.clone();
    for row in &mut destination.declaration_bindings {
        row.join.anchor.revision_id = join.destination_id().to_owned();
    }
    for row in &mut destination.references {
        row.revision_id = join.destination_id().to_owned();
    }
    for row in destination.reference_claims.values_mut() {
        row.revision_id = join.destination_id().to_owned();
    }
    for row in destination.producer_uses.values_mut() {
        if let super::super::join::ProducerUse::Reference(row) = row {
            row.revision_id = join.destination_id().to_owned();
            row.provenance_id = rejoin_provenance_id(
                &row.derived_from.provenance_id,
                join.destination_id(),
                semantic::EvidenceKind::SemanticReference,
            );
        }
    }
    for row in &mut destination.call_bindings {
        row.join.anchor.revision_id = join.destination_id().to_owned();
        // A reused row is no destination classification of a target outside the reused
        // documents: the rejoin takes the captured one under its own rule, as FULL does (#557).
        if let Some(semantic::Target::Internal { document, .. }) = &row.declared_target
            && !reused_source(join, document)?
        {
            row.declared_target = None;
        }
    }
    Ok(Prepared {
        facts,
        destination,
        reservation,
        regions,
    })
}

/// The typed per-event decode bound (#826's per-row estimate): a decoded event and its parse
/// scratch stay within eight times its JSON body plus 512 bytes.
fn event_bound(body: usize) -> Result<u64> {
    (body as u64)
        .checked_mul(8)
        .and_then(|bytes| bytes.checked_add(512))
        .ok_or_else(|| ScipCaptureError::LimitExceeded("unit expansion".into()).into())
}

/// Admits one original event at its decode bound, then decodes it from `body`, which the
/// caller borrows from SQLite: nothing is allocated before the admission (#394). The returned
/// guard holds the bound until the caller has charged what the event keeps.
fn admit_event(live: &Rc<LiveBudget>, body: &str) -> Result<(Reservation, OriginalRow)> {
    let scratch = live.reserve(event_bound(body.len())?)?;
    let event = serde_json::from_str(body)?;
    Ok((scratch, event))
}

/// The owned bytes one decoded original event keeps once `prepare` has placed it, counted as
/// FULL's `sizes` visitors count the row it becomes: its value, its map entry or child slot,
/// a parent's order slot, and the document and captured revision a reference gains. The few
/// coverage and basis events of a document keep their decode `bound`. The slots of the vector
/// an event is appended to are charged again, at real capacity, by `append`: conservative.
fn retained_bytes(event: &OriginalRow, document: u64, revision: &str, bound: u64) -> Result<u64> {
    use crate::store::native_first::witness::OriginalJoin;
    let join = |row: &OriginalJoin| -> Result<u64> {
        sizes::sum(&[
            sizes::document(&row.document)?,
            sizes::text(&row.revision_id),
            sizes::text(&row.content_hash),
            sizes::optional(&row.diagnostic),
        ])
    };
    let target =
        |target: &Option<semantic::Target>| target.as_ref().map_or(Ok(0), sizes::target_payload);
    let string = |value: &str| sizes::sum(&[sizes::slots::<String>(1)?, sizes::text(value)]);
    match event {
        OriginalRow::Coverage(_)
        | OriginalRow::Basis(_)
        | OriginalRow::ProducerReference(_)
        | OriginalRow::ReferenceRegion(_) => Ok(bound),
        OriginalRow::CoverageRole { .. } | OriginalRow::ReferenceRole { .. } => {
            sizes::slots::<semantic::Role>(1)
        }
        OriginalRow::BasisLookupDependency { key, .. } => string(key),
        OriginalRow::Provenance(row) => sizes::sum(&[
            sizes::map_entries::<String, crate::store::native_first::witness::OriginalProvenance>(
                1,
            )?,
            sizes::text(&row.id),
            sizes::text(&row.id),
            sizes::text(&row.content_hash),
            sizes::text(&row.derived_from.provenance_id),
            sizes::text(&row.derived_from.fact_digest),
        ]),
        OriginalRow::Symbol(row) => sizes::sum(&[
            sizes::slots::<i64>(1)?,
            sizes::map_entries::<i64, semantic::Symbol>(1)?,
            sizes::symbol_key(&row.key)?,
            sizes::optional(&row.display_name),
            sizes::text(&row.provenance_id),
        ]),
        OriginalRow::SymbolTarget { target, .. }
        | OriginalRow::ReferenceCandidate { target, .. }
        | OriginalRow::CallCandidate { target, .. }
        | OriginalRow::CallDispatch { target, .. } => sizes::target(target),
        OriginalRow::DeclarationBinding(row) => sizes::sum(&[
            sizes::slots::<i64>(1)?,
            sizes::map_entries::<i64, semantic::DeclarationBinding>(1)?,
            sizes::optional(&row.syntax_id),
            join(&row.join)?,
            sizes::text(&row.provenance_id),
        ]),
        OriginalRow::DeclarationSymbol { key, .. } => sizes::sum(&[
            sizes::slots::<semantic::SymbolKey>(1)?,
            sizes::symbol_key(key)?,
        ]),
        OriginalRow::DeclarationCandidate { id, .. }
        | OriginalRow::CallJoinCandidate { id, .. } => string(id),
        OriginalRow::Reference(row) => sizes::sum(&[
            sizes::map_entries::<String, semantic::Reference>(1)?,
            sizes::text(&row.id),
            sizes::text(&row.id),
            sizes::text(&row.owner_syntax_id),
            document,
            sizes::text(revision),
            sizes::text(&row.spelling),
            sizes::text(&row.lookup_key),
            target(&row.declared_target)?,
            sizes::text(&row.provenance_id),
        ]),
        OriginalRow::CallBinding(row) => sizes::sum(&[
            sizes::slots::<i64>(1)?,
            sizes::map_entries::<i64, semantic::CallBinding>(1)?,
            sizes::optional(&row.call_id),
            join(&row.join)?,
            target(&row.declared_target)?,
            sizes::text(&row.provenance_id),
        ]),
        OriginalRow::TypeRelationship { row, .. } => sizes::type_relationship(row),
    }
}

/// The owned bytes of one reference row copied into the claim map, with its key.
fn claim_bytes(row: &semantic::Reference) -> Result<u64> {
    sizes::sum(&[
        sizes::map_entries::<String, semantic::Reference>(1)?,
        sizes::text(&row.provenance_id),
        sizes::reference(row)? - std::mem::size_of::<semantic::Reference>() as u64,
    ])
}

/// Whether `doc` is copied from its published basis (#669 H1): the join neither settles it
/// nor checks its closure; the publisher copies its basis tuple.
pub(super) fn copied(join: &StagedJoin<'_>, doc: &native::DocumentKey) -> Result<bool> {
    exists(
        join.conn(),
        "SELECT 1 FROM source_witnesses w JOIN sources s ON s.ord=w.source_ord \
         WHERE s.language=?1 AND s.path=?2 AND w.decision='copied' AND w.complete=1",
        &[&doc.language, &doc.path],
    )
}

/// Whether `doc`'s source association is reused unchanged from the original import, copied
/// or re-settled.
pub(super) fn reused_source(join: &StagedJoin<'_>, doc: &native::DocumentKey) -> Result<bool> {
    exists(
        join.conn(),
        "SELECT 1 FROM source_witnesses w JOIN sources s ON s.ord=w.source_ord \
         WHERE s.language=?1 AND s.path=?2 AND w.decision IN ('reused','copied') AND w.complete=1",
        &[&doc.language, &doc.path],
    )
}

/// Appends the child or order entry at `ordinal`. A growth charges the doubled buffer to
/// `retained` before it is allocated, while the old one is still live, and releases the old
/// buffer's charge after (FULL's `append_reserved_with`, #865): what `prepare` keeps is charged
/// at its real capacity. The entry's own payload is charged by `retained_bytes`.
fn append<T>(
    retained: &mut Reservation,
    values: &mut Vec<T>,
    ordinal: i64,
    value: T,
) -> Result<()> {
    anyhow::ensure!(
        usize::try_from(ordinal)? == values.len(),
        "original child ordinal gap"
    );
    super::streaming::append_reserved_with(values, 0, retained, || value)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #865, #394: an original event is admitted at its decode bound before anything of it is
    /// allocated. A budget below the bound refuses it typed, at the same allocation peak as the
    /// budget's own refusal; a budget at the bound decodes it.
    #[test]
    fn original_event_is_admitted_before_it_is_decoded() {
        let body = serde_json::to_string(&OriginalRow::DeclarationCandidate {
            row_id: 1,
            ordinal: 0,
            id: "sid:v1:".repeat(64),
        })
        .unwrap();
        let bound = event_bound(body.len()).unwrap();
        assert!(bound > body.len() as u64);
        let denied = LiveBudget::new(bound - 1);
        let (refused, _, refusal_peak) =
            crate::test_alloc::measure_peak(|| admit_event(&denied, &body).err());
        let (_, _, reserve_peak) = crate::test_alloc::measure_peak(|| denied.reserve(bound).err());
        assert_eq!(
            refusal_peak, reserve_peak,
            "nothing allocated before the refusal"
        );
        assert!(matches!(
            refused.unwrap().downcast_ref::<ScipCaptureError>(),
            Some(ScipCaptureError::LimitExceeded(name)) if name == "unit expansion"
        ));
        assert_eq!(denied.high_water(), 0);
        let allowed = LiveBudget::new(bound);
        let (scratch, event) = admit_event(&allowed, &body).unwrap();
        assert_eq!(scratch.bytes(), bound);
        assert!(matches!(event, OriginalRow::DeclarationCandidate { .. }));
    }

    #[test]
    fn original_children_require_contiguous_ordinals() {
        let budget = LiveBudget::new(1 << 20);
        let mut retained = budget.reserve(0).unwrap();
        let mut values = Vec::new();
        append(&mut retained, &mut values, 0, "first").unwrap();
        assert!(append(&mut retained, &mut values, 2, "gap").is_err());
        assert!(append(&mut retained, &mut values, 0, "duplicate").is_err());
        append(&mut retained, &mut values, 1, "second").unwrap();
        assert_eq!(values, ["first", "second"]);
    }

    /// #865: a child or order vector is charged at its real capacity, and a growth admits the
    /// doubled buffer while the old one is still live. A budget that holds the vector's logical
    /// length after the fifth append, but not that growth peak, refuses it typed and leaves the
    /// vector as it was.
    #[test]
    fn original_child_growth_is_admitted_at_capacity_and_peak() {
        let slot = std::mem::size_of::<u64>() as u64;
        let fill = |limit: u64| {
            let budget = LiveBudget::new(limit);
            let mut retained = budget.reserve(0).unwrap();
            let mut values: Vec<u64> = Vec::new();
            for ordinal in 0..4 {
                append(&mut retained, &mut values, ordinal, 0).unwrap();
            }
            assert_eq!(values.capacity(), 4);
            assert_eq!(retained.bytes(), 4 * slot, "charged at capacity 4");
            let result = append(&mut retained, &mut values, 4, 0);
            (result, values, retained.bytes(), budget.high_water())
        };
        // Five logical slots fit, but the growth needs the old 4 and the new 8 at once.
        let (refused, values, bytes, _) = fill(5 * slot);
        assert!(matches!(
            refused.unwrap_err().downcast_ref::<ScipCaptureError>(),
            Some(ScipCaptureError::LimitExceeded(name)) if name == "unit expansion"
        ));
        assert_eq!((values.len(), values.capacity(), bytes), (4, 4, 4 * slot));
        // Twelve slots admit the peak; the old buffer's charge is released after the growth.
        let (grown, values, bytes, peak) = fill(12 * slot);
        grown.unwrap();
        assert_eq!((values.len(), values.capacity()), (5, 8));
        assert_eq!((bytes, peak), (8 * slot, 12 * slot));
    }
}
