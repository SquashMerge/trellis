//! The join driver: occurrences, references, calls and their settlement.
#[cfg(test)]
use super::work::complexity_work;
#[cfg(feature = "test-support")]
use super::work::count_publication_work;
use super::{
    TargetCallable,
    coordinates::{CoordinateMaps, InventoryIndex},
    declares_only,
    dispatch::{CallShape, MeasuredOccurrence, call_dispatch, call_shape},
    join_store::{
        DocumentJoinState, GlobalDiscoverySink, GlobalJoinReads, IndexedJoinStore, JoinSink,
        JoinStore, OccurrenceRow,
    },
    keys::{
        claim_target, defining_key, may_be_declared, scoped_declaration_targets, scoped_symbol_key,
        symbol_key, using_key,
    },
    measured::{MeasuredFacts, ReferenceGap, ScopedKey},
    memory::{MemoryJoinSink, MemoryJoinStore},
    relationships::join_type_relationships,
    role_sites::RoleSites,
    settled_dispatch, staged,
};
use crate::{
    native_evidence as native, native_ids,
    scip_raw::{CapturedClaim, CapturedScipInventory},
    semantic_evidence as semantic,
};
use anyhow::{Context, Result};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default)]
pub struct JoinedFacts {
    pub symbols: Vec<semantic::Symbol>,
    pub declaration_bindings: Vec<semantic::DeclarationBinding>,
    pub references: Vec<semantic::Reference>,
    pub reference_claims: BTreeMap<String, semantic::Reference>,
    pub call_bindings: Vec<semantic::CallBinding>,
    pub type_relationships: Vec<semantic::TypeRelationship>,
    pub joins: Vec<(String, semantic::Join)>,
    pub diagnostics: BTreeMap<native::DocumentKey, BTreeSet<String>>,
    /// Raw proofs of a reused document fused into another proof's reference row: they keep
    /// their minted proof but own no row.
    pub fused_proofs: BTreeSet<String>,
    /// The proofs of a reference row that a fused call proof also claims.
    pub fused_calls: BTreeSet<String>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct SettledFacts {
    pub(super) native: JoinedFacts,
    pub(super) producer_uses: BTreeMap<String, ProducerUse>,
    /// Uses of made-up names (#1979), by language.
    pub(super) uncertain_uses: BTreeMap<String, u64>,
}

impl std::ops::Deref for SettledFacts {
    type Target = JoinedFacts;

    fn deref(&self) -> &Self::Target {
        &self.native
    }
}

impl std::ops::DerefMut for SettledFacts {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.native
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ReferenceSkip {
    CrossesReferenceGap,
    MissingReferenceTarget,
    AmbiguousReferenceTarget,
    UnacceptedNativeReference,
}

#[derive(Clone, Debug, PartialEq, Eq)]
// Almost every item is a `Reference`, so boxing it would add an allocation per row.
#[allow(clippy::large_enum_variant)]
pub(super) enum ProducerUse {
    Reference(semantic::ProducerReference),
    Skip {
        anchor: semantic::MeasuredAnchor,
        raw: String,
        reason: ReferenceSkip,
        /// The kind of native gap the skip is tallied under. A generated use has none: the
        /// tallies count names the source has (#1690 C3).
        gap_kind: Option<usize>,
    },
}

impl ProducerUse {
    pub(super) fn raw_proof(&self) -> &str {
        match self {
            Self::Reference(row) => &row.derived_from.provenance_id,
            Self::Skip { raw, .. } => raw,
        }
    }

    pub(super) fn site(&self) -> (&native::DocumentKey, &native::Range) {
        match self {
            Self::Reference(row) => (&row.document, &row.range),
            Self::Skip { anchor, .. } => (&anchor.document, &anchor.range),
        }
    }

    pub(super) fn opaque_gap(&self) -> Option<usize> {
        match self {
            Self::Skip {
                reason:
                    ReferenceSkip::MissingReferenceTarget | ReferenceSkip::AmbiguousReferenceTarget,
                gap_kind,
                ..
            } => *gap_kind,
            _ => None,
        }
    }

    pub(super) fn blocks_region(&self, recovered: bool) -> bool {
        !recovered || matches!(self, Self::Skip { .. })
    }
}

/// Eligibility only attests the source. The target is re-settled separately:
/// a missing target cannot turn an existing source association into a failure
/// for the entire document.
pub(super) fn producer_source_rejoins<S: JoinStore>(
    captured: Option<&ProducerUse>,
    authored_native: bool,
    destination: &S,
    reference: &semantic::Join,
) -> Result<Option<bool>> {
    if authored_native {
        return Ok(None);
    }
    match captured {
        Some(ProducerUse::Reference(_)) => Ok(Some(
            destination.reference_gap(&reference.anchor)? == ReferenceGap::Contained,
        )),
        Some(ProducerUse::Skip { .. }) => Ok(Some(true)),
        None if destination.reference_gap(&reference.anchor)? != ReferenceGap::None => {
            Ok(Some(true))
        }
        None => Ok(None),
    }
}

pub(super) fn prefer_producer_proof(
    candidate: &semantic::ProducerReference,
    current: &semantic::ProducerReference,
) -> bool {
    // One proof gives a row its use, origin and trigger (#1690 C3): a call proof first, then
    // the nearest origin, then phase 1's order.
    fn rank(row: &semantic::ProducerReference) -> impl Ord + '_ {
        (
            row.use_kind,
            row.expansion.is_none(),
            row.expansion.as_ref().map(|expansion| expansion.origin),
            &row.derived_from.fact_digest,
            &row.derived_from.provenance_id,
        )
    }
    rank(candidate) < rank(current)
}

pub(super) fn destination_reference<'a>(
    original: &semantic::ProducerReference,
    occurrence: Option<&'a ProducerUse>,
) -> Option<&'a semantic::ProducerReference> {
    match occurrence? {
        ProducerUse::Reference(row)
            if row.target_document == original.target_document
                && row.target_syntax_id == original.target_syntax_id =>
        {
            Some(row)
        }
        _ => None,
    }
}

/// Classify admitted occurrence claims against a measured native snapshot. The caller owns
/// captured proof persistence and publication; this function never consults mutable files.
pub fn join_inventory(
    inventory: &CapturedScipInventory,
    native: &native::Artifact,
    sources: &BTreeMap<native::DocumentKey, Vec<u8>>,
    admitted_encoding: u8,
) -> Result<JoinedFacts> {
    let raw_index = InventoryIndex::new(inventory)?;
    let coordinates = CoordinateMaps::new(inventory, native, sources, admitted_encoding)?;
    let measured = MeasuredFacts::new(native, sources)?;
    let store = MemoryJoinStore::new(&raw_index, &coordinates, &measured, sources);
    Ok(join_into_facts(admitted_encoding, &store)?.native)
}

pub(super) fn join_into_facts<S: IndexedJoinStore>(
    admitted_encoding: u8,
    store: &S,
) -> Result<SettledFacts> {
    let mut sink = MemoryJoinSink::default();
    join_inventory_indexed(admitted_encoding, store, &mut sink)?;
    Ok(sink.into_facts())
}

fn join_inventory_indexed<S: IndexedJoinStore, K: JoinSink>(
    admitted_encoding: u8,
    store: &S,
    out: &mut K,
) -> Result<()> {
    let mut index = build_join_index(admitted_encoding, store)?;
    emit_join_symbols(store, &index, out)?;
    join_occurrences(admitted_encoding, store, &mut index, out)?;
    settle_join_references(store, &mut index, out)?;
    join_type_relationships(store, &mut index, out)
}

/// Whether the evidence of `caller` was captured with the JavaScript file that the TypeScript
/// file at `path` compiles to (#2005). A JavaScript call that TypeScript resolves to `path` then
/// probably runs that file.
fn has_javascript_twin<S: JoinStore>(
    store: &S,
    caller: &native::DocumentKey,
    path: &str,
) -> Result<bool> {
    let twin = [
        (".mts", ".mjs"),
        (".cts", ".cjs"),
        (".tsx", ".js"),
        (".ts", ".js"),
    ]
    .into_iter()
    .find_map(|(from, to)| Some(format!("{}{to}", path.strip_suffix(from)?)));
    twin.map_or(Ok(false), |twin| store.captured_with(caller, &twin))
}

#[allow(clippy::too_many_arguments)]
fn measure_occurrence<S: JoinStore>(
    store: &S,
    claim: &CapturedClaim,
    doc: &native::DocumentKey,
    symbol: &str,
    roles: u64,
    range: native::Range,
    records_callable: bool,
    operation: &mut S::Operation,
) -> Result<Option<MeasuredOccurrence>> {
    // Valid empty module markers retain their raw proof and declared symbol,
    // but cannot author a measured name, reference or call association.
    if range.start == range.end {
        return Ok(None);
    }
    let binding = store.join_reserved(
        doc,
        range.clone(),
        semantic::JoinKind::DeclarationName,
        operation,
    )?;
    let reference =
        store.join_reserved(doc, range.clone(), semantic::JoinKind::Reference, operation)?;
    let call = store.join_reserved(doc, range.clone(), semantic::JoinKind::Callee, operation)?;
    let mut callable = TargetCallable::Other;
    let compatible_syntax_id = if roles & 1 != 0 && binding.status == semantic::JoinStatus::Exact {
        let candidate = store
            .declaration_of(doc, &binding.candidate_ids[0])?
            .context("missing exact native declaration")?;
        let parent = TargetCallable::parent(store, &candidate)?;
        callable = if !candidate.is_js_const() {
            TargetCallable::of(&candidate, parent.as_deref())
        } else if !records_callable {
            TargetCallable::Other
        } else if let Some(captured) = store.captured_constant(doc, &candidate.syntax_id)? {
            captured
        } else {
            super::constants::callable_of(&store.function_constants(doc)?, &candidate)
        };
        if matches!(
            callable,
            TargetCallable::FreeFunction
                | TargetCallable::Constructor
                | TargetCallable::FunctionConstant
                | TargetCallable::OwnFileConstant
        ) && doc.language == "typescript"
            && declares_only(
                &candidate,
                &store.bytes_of(doc)?.context("missing declaration source")?,
                &store.ambient_ranges(doc)?,
            )
        {
            callable = TargetCallable::Other;
        }
        // A stated SCIP kind must agree with the measured native kind. An unspecified kind
        // (`0`, as scip-typescript 0.4.0 emits for every symbol) states nothing to conflict,
        // so it defers to the measured native kind of this exact, authenticated target (#473).
        let compatible = store
            .symbol_kind(&doc.language, &doc.path, symbol)?
            .is_some_and(|kind| match candidate.kind.as_str() {
                _ if kind == 0 => true,
                // rust-analyzer 1.98.1 states `Struct`, `Trait` and `Union` for those native
                // Rust types (supervisor amendment 2026-11-19 under #473/#557, #1231).
                "type" => matches!(kind, 7 | 11 | 21 | 49 | 53 | 59),
                // rust-analyzer 1.98.1 states `EnumMember` for every enum variant (owner ruling
                // 2026-11-19, #1234).
                "variant" => kind == 12,
                // Native JavaScript represents a class constructor as a method. SCIP can
                // state either its constructor semantics or its method declaration shape.
                "method"
                    if matches!(
                        candidate.document.language.as_str(),
                        "javascript" | "typescript"
                    ) && candidate.lookup_key.as_deref() == Some("constructor") =>
                {
                    matches!(kind, 9 | 26)
                }
                // rust-analyzer 1.98.1 states `TraitMethod` for a bodiless trait method and
                // `StaticMethod` for an associated function without `self` (#557).
                "method" => matches!(kind, 26 | 70 | 80),
                // A root module joins only a whole-document module definition (#1235), for
                // which rust-analyzer 1.98.1 states `Module` (29).
                "module" => kind == 29,
                _ => true,
            });
        if compatible {
            store.reserve_operation(operation, || Ok(binding.candidate_ids[0].len() as u64))?;
        }
        compatible.then(|| binding.candidate_ids[0].clone())
    } else {
        None
    };
    store.reserve_operation(operation, || {
        staged::sizes::sum(&[
            (std::mem::size_of::<OccurrenceRow>() - 3 * std::mem::size_of::<semantic::Join>())
                as u64,
            claim.captured_proof_id.len() as u64,
            claim.fact_digest.len() as u64,
            staged::sizes::document(doc)?,
            symbol.len() as u64,
        ])
    })?;
    Ok(Some(MeasuredOccurrence {
        row: OccurrenceRow {
            proof_id: claim.captured_proof_id.clone(),
            fact_digest: claim.fact_digest.clone(),
            document: doc.clone(),
            symbol: symbol.to_owned(),
            roles,
            binding,
            reference,
            call,
        },
        compatible_syntax_id,
        callable,
    }))
}

pub(super) fn discover_join_claim<S: JoinStore, G: GlobalDiscoverySink>(
    admitted_encoding: u8,
    store: &S,
    global: &mut G,
    claim: &CapturedClaim,
    operation: &mut S::Operation,
) -> Result<Option<(native::Range, OccurrenceRow)>> {
    #[cfg(feature = "test-support")]
    let revision_id = store.revision_id();
    store.charge(1)?;
    store.lookup_proof(
        &claim.captured_proof_id,
        &claim.envelope.record_kind,
        &claim.fact_digest,
    )?;
    store.reserve_operation(operation, || {
        staged::sizes::sum(&[
            std::mem::size_of::<native::DocumentKey>() as u64,
            store.source_set_id().len() as u64,
            claim.language.len() as u64,
            claim.envelope.relative_path.len() as u64,
        ])
    })?;
    let doc = native::DocumentKey {
        source_set_id: store.source_set_id().to_owned(),
        language: claim.language.clone(),
        path: claim.envelope.relative_path.clone(),
    };
    store
        .bytes_of(&doc)?
        .context("missing admitted claim document")?;
    let target = claim_target(store.source_set_id(), claim);
    if claim.envelope.record_kind == "symbolInformation" {
        if let Some(symbol) = claim.envelope.raw["symbol"].as_str() {
            global.symbol_presence(symbol, target.as_ref(), false, true)?;
        }
    } else if claim.envelope.record_kind == "occurrence" {
        let symbol = claim.envelope.raw["symbol"]
            .as_str()
            .filter(|s| !s.is_empty())
            .context("missing occurrence symbol")?;
        let range = store.occurrence_range(claim, admitted_encoding)?;
        #[cfg(feature = "test-support")]
        count_publication_work(|work| {
            if work.destination_revision == revision_id {
                work.destination_role_parses += 1;
            } else {
                work.original_role_parses += 1;
            }
        });
        let roles = claim.envelope.raw["symbolRoles"]
            .as_u64()
            .context("invalid occurrence roles")?;
        let _syntax_kind = claim.envelope.raw["syntaxKind"]
            .as_i64()
            .context("invalid syntax kind")?;
        let declaration = roles & 1 != 0;
        if declaration {
            global.symbol_presence(symbol, target.as_ref(), true, false)?;
        }
        let Some(measured) = measure_occurrence(
            store,
            claim,
            &doc,
            symbol,
            roles,
            range.clone(),
            G::RECORDS_CALLABLES,
            operation,
        )?
        else {
            return Ok(None);
        };
        if roles & 1 != 0 && measured.row.binding.status == semantic::JoinStatus::Exact {
            let key = defining_key(symbol, &doc, target.as_ref());
            store.reserve_operation(operation, || {
                staged::sizes::sum(&[
                    std::mem::size_of::<ScopedKey>() as u64,
                    symbol.len() as u64,
                    key.1.as_ref().map_or(Ok(0), staged::sizes::document)?,
                    std::mem::size_of::<native::DocumentKey>() as u64,
                    staged::sizes::document(&doc)?,
                    std::mem::size_of::<String>() as u64,
                    measured.row.binding.candidate_ids[0].len() as u64,
                ])
            })?;
            global.exact_definition(
                key,
                doc.clone(),
                measured.row.binding.candidate_ids[0].clone(),
                measured.compatible_syntax_id.is_some(),
                measured.callable,
            )?;
        }
        return Ok(Some((range, measured.row)));
    }
    Ok(None)
}

pub(super) fn build_join_index<S: IndexedJoinStore>(
    admitted_encoding: u8,
    store: &S,
) -> Result<S::Index> {
    let mut index = store.new_index();
    let mut rows = Vec::new();
    for claim in store.claims() {
        let claim = claim?;
        let mut operation = store.operation()?;
        rows.extend(discover_join_claim(
            admitted_encoding,
            store,
            &mut index,
            &claim,
            &mut operation,
        )?);
    }
    // Which names are uncertain depends on every definition.
    store.record_split_names(&index);
    for (range, row) in rows {
        index.put_type_use(&row.document, range.start, range.end, &row.symbol)?;
        mark_uncertain_place(store, &mut index, &row, &range)?;
        index.put_occurrence(row)?;
    }
    Ok(index)
}

/// The captured join diagnostic of a document that gives a shared symbol key (#1602).
pub(super) const SHARED_SYMBOL_KEY: &str = "duplicate_symbol_key";

/// Whether `doc` reports a captured join diagnostic at a rejoin's destination: any the captured
/// join gave it, except a shared key's, which the destination's own join decides over the
/// claims it keeps (#1611). On a shared pin both joins are one. A witnessed settlement carries
/// the original's stored flag as an empty code set: the witness declined every restore
/// (#1611), so that flag stands as it is.
pub(super) fn reports_captured_diagnostic(
    captured: &BTreeMap<native::DocumentKey, BTreeSet<String>>,
    destination: &BTreeMap<native::DocumentKey, BTreeSet<String>>,
    doc: &native::DocumentKey,
) -> bool {
    captured
        .get(doc)
        .is_some_and(|codes| codes.is_empty() || codes.iter().any(|code| code != SHARED_SYMBOL_KEY))
        || destination
            .get(doc)
            .is_some_and(|codes| codes.contains(SHARED_SYMBOL_KEY))
}

pub(super) fn emit_join_symbols<S: JoinStore, G: GlobalJoinReads, K: JoinSink>(
    store: &S,
    index: &G,
    out: &mut K,
) -> Result<()> {
    let source_set_id = store.source_set_id();
    for claim in store.claims() {
        let claim = claim?;
        if claim.envelope.record_kind != "symbolInformation" {
            continue;
        }
        let mut operation = store.operation()?;
        store.reserve_operation(&mut operation, || {
            staged::sizes::sum(&[
                std::mem::size_of::<native::DocumentKey>() as u64,
                source_set_id.len() as u64,
                claim.language.len() as u64,
                claim.envelope.relative_path.len() as u64,
            ])
        })?;
        let doc = native::DocumentKey {
            source_set_id: source_set_id.to_owned(),
            language: claim.language.clone(),
            path: claim.envelope.relative_path.clone(),
        };
        let key = claim.envelope.raw["symbol"]
            .as_str()
            .filter(|s| !s.is_empty())
            .context("missing symbol key")?;
        let scoped = defining_key(key, &doc, claim_target(source_set_id, &claim).as_ref());
        // A key another symbol information of the artifact also defines names no one symbol
        // (#1602): its rows are left out, and the document reports why.
        if store.shared_symbol_information(&claim)? {
            out.diagnostic(&doc, SHARED_SYMBOL_KEY)?;
            continue;
        }
        let declarations = scoped_declaration_targets(store, index, &scoped, &mut operation)?;
        let display_name = claim.envelope.raw["displayName"]
            .as_str()
            .filter(|s| !s.is_empty());
        store.reserve_operation(&mut operation, || {
            staged::sizes::sum(&[
                std::mem::size_of::<semantic::Symbol>() as u64,
                key.len() as u64,
                scoped.1.as_ref().map_or(Ok(0), staged::sizes::document)?,
                display_name.map_or(0, |s| s.len() as u64),
                claim.captured_proof_id.len() as u64,
            ])
        })?;
        out.symbol(semantic::Symbol {
            key: scoped_symbol_key(&scoped),
            display_name: display_name.map(str::to_owned),
            declarations,
            provenance_id: claim.captured_proof_id.clone(),
        })?;
    }
    Ok(())
}

fn join_occurrences<S: IndexedJoinStore, K: JoinSink>(
    admitted_encoding: u8,
    store: &S,
    index: &mut S::Index,
    out: &mut K,
) -> Result<()> {
    let mut role_sites = None;
    for ordinal in 0..index.occurrence_count() {
        let mut operation = store.operation()?;
        store.reserve_operation(&mut operation, || index.occurrence_clone_bytes(ordinal))?;
        let row = index.occurrence(ordinal)?;
        join_occurrence(
            admitted_encoding,
            store,
            index,
            out,
            row,
            &mut role_sites,
            &mut operation,
        )?;
    }
    Ok(())
}

/// One measured occurrence with its claim, as the reference and call steps of
/// [`join_occurrence`] read it.
#[derive(Clone, Copy)]
struct Occurrence<'a> {
    revision_id: &'a str,
    claim: &'a CapturedClaim,
    doc: &'a native::DocumentKey,
    symbol: &'a str,
    roles: u64,
    binding: &'a semantic::Join,
    reference: &'a semantic::Join,
    call: &'a semantic::Join,
    /// The invocation the producer's enclosing range exactly joins, if any.
    invocation: &'a Option<semantic::Join>,
    /// The measured call this use occurrence names (#444), if any.
    witness: Option<&'a semantic::Join>,
}

/// What an occurrence's symbol resolves to: one asserted target is `resolved`, several are
/// `candidates`.
struct Targets {
    resolution: semantic::Resolution,
    resolved: Option<semantic::Target>,
    candidates: Vec<semantic::Target>,
}

impl Targets {
    const NONE: Self = Self {
        resolution: semantic::Resolution::Unresolved,
        resolved: None,
        candidates: Vec::new(),
    };
}

/// Marks the place of an occurrence that uses a made-up name (#1979). The other names used there
/// lose their target too: alone, they would look like the only target. A made-up name that is only
/// defined at the place, as by the shorthand `{ cache }`, says nothing about them.
pub(super) fn mark_uncertain_place<S: JoinStore, I: DocumentJoinState>(
    store: &S,
    index: &mut I,
    row: &OccurrenceRow,
    range: &native::Range,
) -> Result<()> {
    if row.roles & 1 == 0 && store.uncertain_name(&row.document, &row.symbol)? {
        index.put_uncertain_place(&row.document, range.start, range.end)?;
    }
    Ok(())
}

pub(super) fn join_occurrence<S: JoinStore, I: DocumentJoinState, K: JoinSink>(
    admitted_encoding: u8,
    store: &S,
    index: &mut I,
    out: &mut K,
    measured: OccurrenceRow,
    role_sites: &mut Option<(native::DocumentKey, RoleSites, S::Operation)>,
    operation: &mut S::Operation,
) -> Result<()> {
    let revision_id = store.revision_id();
    let OccurrenceRow {
        proof_id,
        fact_digest,
        document: doc,
        symbol,
        roles,
        binding,
        reference,
        call,
    } = measured;
    let claim = store.claim(&proof_id, "occurrence", &fact_digest)?;
    // A definition that Trellis doesn't measure as a declaration (`{ open: 2 }`, `{ open }`) is
    // stored as a use, so it is one here (#1979).
    let declared = roles & 1 != 0
        && matches!(
            binding.status,
            semantic::JoinStatus::Exact | semantic::JoinStatus::Ambiguous
        );
    let made_up = !declared && store.uncertain_name(&doc, &symbol)?;
    let place = &reference.anchor.range;
    let uncertain =
        made_up || (!declared && index.uncertain_place(&doc, place.start, place.end)?);
    let (key, targets) = if uncertain {
        (symbol_key(&symbol, &doc), Targets::NONE)
    } else {
        resolve_targets(store, index, &claim, &symbol, &doc, operation)?
    };
    if roles & 1 != 0 {
        emit_declaration_binding(store, out, &claim, &binding, &key, operation)?;
    }
    out.join(&claim.captured_proof_id, &reference)?;
    let invocation =
        enclosing_invocation(admitted_encoding, store, &claim, &doc, roles, operation)?;
    // The measured call this use occurrence names (#444). SCIP has no call role, and
    // scip-typescript, scip-java and Pyrefly never give a reference an enclosing range,
    // so the occurrence's exact span on one measured callee identifies the call by itself.
    // A producer-supplied enclosing range that exactly joins an invocation must join that
    // same call; one that joins none is absent, and the exact callee span alone decides.
    let witness = match &invocation {
        Some(j) => (j.status == semantic::JoinStatus::Exact
            && (call.status != semantic::JoinStatus::Exact
                || call.candidate_ids == j.candidate_ids))
            .then_some(j),
        None => (roles & 1 == 0 && call.status == semantic::JoinStatus::Exact).then_some(&call),
    };
    let occurrence = Occurrence {
        revision_id,
        claim: &claim,
        doc: &doc,
        symbol: &symbol,
        roles,
        binding: &binding,
        reference: &reference,
        call: &call,
        invocation: &invocation,
        witness,
    };
    let native_accepted = if reference.status == semantic::JoinStatus::Exact {
        join_reference(
            store, index, out, occurrence, &targets, role_sites, operation,
        )?
    } else {
        false
    };
    if made_up && roles & 1 == 0 {
        out.uncertain_use(&doc.language);
    }
    if roles & 1 == 0 {
        let measured = [reference.status, call.status].contains(&semantic::JoinStatus::Exact);
        if !native_accepted {
            let gap = store.reference_gap(&reference.anchor)?;
            // An uncertain use where Trellis measured nothing (`box["open"]()`) has no place in
            // the index, so it is a gap of its document (#1979).
            if gap != ReferenceGap::None || (uncertain && !measured) {
                out.producer_reference(classify_producer_use(
                    store, index, occurrence, &targets, gap, role_sites, operation,
                )?)?;
            }
        }
        join_call(store, index, out, occurrence, targets, operation)?;
    }
    Ok(())
}

fn classify_producer_use<S: JoinStore, I: DocumentJoinState>(
    store: &S,
    index: &I,
    occurrence: Occurrence<'_>,
    targets: &Targets,
    gap: ReferenceGap,
    role_sites: &mut Option<(native::DocumentKey, RoleSites, S::Operation)>,
    operation: &mut S::Operation,
) -> Result<ProducerUse> {
    let Occurrence {
        claim,
        doc,
        reference,
        call,
        ..
    } = occurrence;
    let anchor = &reference.anchor;
    let skip = if gap == ReferenceGap::Crossing {
        Some(ReferenceSkip::CrossesReferenceGap)
    } else if reference.status == semantic::JoinStatus::Exact {
        Some(ReferenceSkip::UnacceptedNativeReference)
    } else if targets.resolution == semantic::Resolution::Ambiguous {
        Some(ReferenceSkip::AmbiguousReferenceTarget)
    } else if targets.resolution != semantic::Resolution::Resolved {
        Some(ReferenceSkip::MissingReferenceTarget)
    } else {
        None
    };
    store.reserve_operation(operation, || {
        staged::sizes::sum(&[
            std::mem::size_of::<ProducerUse>() as u64,
            staged::sizes::document(doc)?,
            anchor.revision_id.len() as u64,
            anchor.content_hash.len() as u64,
            claim.captured_proof_id.len() as u64,
        ])
    })?;
    if let Some(skip) = skip {
        return Ok(ProducerUse::Skip {
            anchor: anchor.clone(),
            raw: claim.captured_proof_id.clone(),
            reason: skip,
            gap_kind: Some(semantic::CoverageReasons::gap_kind(
                reference.diagnostic.as_deref(),
            )),
        });
    }
    let extension = store.use_extension(claim)?;
    let owner = store.reference_owner(doc, &anchor.range, operation)?;
    let Some(semantic::Target::Internal {
        document: target,
        syntax_id,
        ..
    }) = &targets.resolved
    else {
        anyhow::bail!("resolved producer use without an internal declaration");
    };
    let roles = assign_roles(
        store,
        index,
        occurrence,
        &anchor.range,
        false,
        false,
        role_sites,
        operation,
    )?;
    store.reserve_operation(operation, || {
        staged::sizes::sum(&[
            staged::sizes::document(target)?,
            staged::sizes::text(syntax_id),
            staged::sizes::slots::<semantic::Role>(roles.len())?,
            claim.fact_digest.len() as u64,
            64,
            extension
                .as_ref()
                .map_or(0, |(_, proof)| staged::sizes::derived_from(proof)),
        ])
    })?;
    // A use the producer calls stays a reference unless a recorded `callee` gap also contains
    // it (#1690 C1): native measurement covered the site otherwise and found no call.
    let callee_gap =
        call.status == semantic::JoinStatus::Unsupported && store.measures_calls(doc)?;
    let (extension, extension_derived_from) = extension.unzip();
    Ok(ProducerUse::Reference(semantic::ProducerReference {
        document: doc.clone(),
        revision_id: anchor.revision_id.clone(),
        content_hash: anchor.content_hash.clone(),
        range: anchor.range.clone(),
        target_document: target.clone(),
        target_syntax_id: syntax_id.clone(),
        owner_syntax_id: owner,
        roles: roles.into_iter().collect(),
        provenance_id: super::rejoin_provenance_id(
            &claim.captured_proof_id,
            &anchor.revision_id,
            semantic::EvidenceKind::SemanticReference,
        ),
        derived_from: semantic::DerivedFrom {
            provenance_id: claim.captured_proof_id.clone(),
            record_kind: semantic::RecordKind::Occurrence,
            fact_digest: claim.fact_digest.clone(),
        },
        use_kind: if callee_gap && extension.as_ref().is_some_and(|extension| extension.call) {
            semantic::ProducerUseKind::Call
        } else {
            semantic::ProducerUseKind::Reference
        },
        expansion: extension.map(|extension| extension.expansion),
        extension_derived_from,
        matched_claims: 1,
    }))
}

/// The producer use a `generatedUse` claim admits (#1690 C3), or its typed skip. It is not a
/// source occurrence: it takes part in no native join, and its place is the recorded gap that
/// holds its trigger. `None` when no gap touches the trigger, so nothing there is unmeasured.
pub(super) fn join_generated_use<S: JoinStore, I: DocumentJoinState>(
    store: &S,
    index: &I,
    claim: &CapturedClaim,
    doc: &native::DocumentKey,
    operation: &mut S::Operation,
) -> Result<Option<ProducerUse>> {
    let raw = &claim.envelope.raw;
    let fact = <semantic::GeneratedUse as serde::Deserialize>::deserialize(raw)
        .context("staged generated use")?;
    let trigger = fact.expansion.trigger;
    let anchor = store.anchor_reserved(
        doc,
        trigger.range.clone(),
        semantic::JoinKind::Reference,
        operation,
    )?;
    store.reserve_operation(operation, || {
        staged::sizes::sum(&[
            std::mem::size_of::<ProducerUse>() as u64,
            2 * staged::sizes::document(doc)?,
            anchor.revision_id.len() as u64,
            anchor.content_hash.len() as u64,
            2 * claim.captured_proof_id.len() as u64,
            claim.fact_digest.len() as u64,
            64,
            fact.symbol.as_ref().map_or(0, |symbol| symbol.len() as u64),
            staged::sizes::slots::<semantic::Role>(1)?,
        ])
    })?;
    let skip = |reason| {
        Ok(Some(ProducerUse::Skip {
            anchor: anchor.clone(),
            raw: claim.captured_proof_id.clone(),
            reason,
            gap_kind: None,
        }))
    };
    if store.reference_gap(&anchor)? == ReferenceGap::None {
        return Ok(None);
    }
    let Some(gap) =
        store.only_gap_containing(doc, semantic::JoinKind::Reference, &trigger.range)?
    else {
        return skip(ReferenceSkip::CrossesReferenceGap);
    };
    let Some(symbol) = fact.symbol.as_deref() else {
        return skip(ReferenceSkip::MissingReferenceTarget);
    };
    let (_, targets) = resolve_targets(store, index, claim, symbol, doc, operation)?;
    let Some(semantic::Target::Internal {
        document: target,
        syntax_id,
        ..
    }) = targets.resolved
    else {
        return skip(if targets.resolution == semantic::Resolution::Ambiguous {
            ReferenceSkip::AmbiguousReferenceTarget
        } else {
            ReferenceSkip::MissingReferenceTarget
        });
    };
    let owner = match (trigger.kind, &fact.annotated) {
        (crate::semantic_records::ExpansionTriggerKind::MacroInvocation, _) => {
            store.reference_owner(doc, &trigger.range, operation)?
        }
        (_, None) => None,
        (_, Some(name)) => store.exact_candidate(
            doc,
            name.clone(),
            semantic::JoinKind::DeclarationName,
            operation,
        )?,
    };
    let call = fact.call
        && store
            .only_gap_containing(doc, semantic::JoinKind::Callee, &trigger.range)?
            .is_some();
    Ok(Some(ProducerUse::Reference(semantic::ProducerReference {
        document: doc.clone(),
        revision_id: anchor.revision_id.clone(),
        content_hash: anchor.content_hash.clone(),
        range: gap,
        target_document: target,
        target_syntax_id: syntax_id,
        owner_syntax_id: owner,
        // The role `assign_roles` gives a use in a gap whose producer states none.
        roles: vec![semantic::Role::Read],
        provenance_id: super::rejoin_provenance_id(
            &claim.captured_proof_id,
            &anchor.revision_id,
            semantic::EvidenceKind::SemanticReference,
        ),
        derived_from: semantic::DerivedFrom {
            provenance_id: claim.captured_proof_id.clone(),
            record_kind: semantic::RecordKind::GeneratedUse,
            fact_digest: claim.fact_digest.clone(),
        },
        use_kind: if call {
            semantic::ProducerUseKind::Call
        } else {
            semantic::ProducerUseKind::Reference
        },
        expansion: Some(crate::semantic_records::ProducerExpansion {
            origin: fact.expansion.origin,
            trigger,
        }),
        extension_derived_from: None,
        matched_claims: 1,
    })))
}

/// The occurrence's symbol key and the targets it asserts.
fn resolve_targets<S: JoinStore, I: DocumentJoinState>(
    store: &S,
    index: &I,
    claim: &CapturedClaim,
    symbol: &str,
    doc: &native::DocumentKey,
    operation: &mut S::Operation,
) -> Result<(semantic::SymbolKey, Targets)> {
    let target = claim_target(store.source_set_id(), claim);
    let scoped = using_key(index, symbol, doc, target.as_ref())?;
    store.reserve_operation(operation, || {
        staged::sizes::sum(&[
            std::mem::size_of::<semantic::SymbolKey>() as u64,
            symbol.len() as u64,
            scoped.1.as_ref().map_or(Ok(0), staged::sizes::document)?,
        ])
    })?;
    let key = scoped_symbol_key(&scoped);
    let mut asserted = scoped_declaration_targets(store, index, &scoped, operation)?;
    // A symbol the artifact never declares nor describes is external, unless a source of this
    // language wasn't read (#576) or was admitted over a per-document cap with no claims (#634):
    // the producer saw it, but its claims are dropped. Nor is one in the artifact's own
    // crates, unless a derive wrote it: it may be another path to a file that several modules
    // load (#1817).
    if asserted.is_empty()
        && key.scope == semantic::SymbolScope::Global
        && index.presence(symbol, None)? == (false, false)
        && !store.has_unclaimed_source(&doc.language)?
        && !may_be_declared(store, index, symbol, doc, target.as_ref(), operation)?
    {
        store.reserve_operation(operation, || {
            staged::sizes::sum(&[
                staged::sizes::symbol_key(&key)?,
                4 * std::mem::size_of::<semantic::Target>() as u64,
            ])
        })?;
        asserted.push(semantic::Target::External {
            symbol: key.clone(),
        });
    }
    store.reserve_operation(operation, || staged::target_size::sort(&asserted))?;
    asserted.sort_by_key(|t| {
        native_ids::canonical(&serde_json::to_value(t).expect("serializable target"))
    });
    asserted.dedup();
    let (resolution, resolved, candidates) = match asserted.len() {
        0 => (semantic::Resolution::Unresolved, None, vec![]),
        1 => {
            let item = asserted.pop().unwrap();
            let status = if matches!(item, semantic::Target::Internal { .. }) {
                semantic::Resolution::Resolved
            } else {
                semantic::Resolution::External
            };
            (status, Some(item), vec![])
        }
        _ => (semantic::Resolution::Ambiguous, None, asserted),
    };
    Ok((
        key,
        Targets {
            resolution,
            resolved,
            candidates,
        },
    ))
}

/// A definition occurrence: its binding join and the declaration binding row.
fn emit_declaration_binding<S: JoinStore, K: JoinSink>(
    store: &S,
    out: &mut K,
    claim: &CapturedClaim,
    binding: &semantic::Join,
    key: &semantic::SymbolKey,
    operation: &mut S::Operation,
) -> Result<()> {
    out.join(&claim.captured_proof_id, binding)?;
    store.reserve_operation(operation, || {
        staged::sizes::sum(&[
            (std::mem::size_of::<semantic::DeclarationBinding>()
                - std::mem::size_of::<semantic::Join>()) as u64,
            staged::sizes::join(binding)?,
            claim.captured_proof_id.len() as u64,
            if binding.status == semantic::JoinStatus::Exact {
                staged::sizes::sum(&[
                    binding.candidate_ids[0].len() as u64,
                    std::mem::size_of::<semantic::SymbolKey>() as u64,
                    staged::sizes::symbol_key(key)?,
                ])?
            } else {
                0
            },
        ])
    })?;
    out.declaration_binding(semantic::DeclarationBinding {
        syntax_id: (binding.status == semantic::JoinStatus::Exact)
            .then(|| binding.candidate_ids[0].clone()),
        symbols: if binding.status == semantic::JoinStatus::Exact {
            vec![key.clone()]
        } else {
            vec![]
        },
        join: binding.clone(),
        provenance_id: claim.captured_proof_id.clone(),
    })?;
    Ok(())
}

/// The invocation a use occurrence's enclosing range exactly joins, if the producer gave one.
fn enclosing_invocation<S: JoinStore>(
    admitted_encoding: u8,
    store: &S,
    claim: &CapturedClaim,
    doc: &native::DocumentKey,
    roles: u64,
    operation: &mut S::Operation,
) -> Result<Option<semantic::Join>> {
    let invocation = if roles & 1 == 0 && !claim.envelope.raw["enclosingRange"].is_null() {
        let span = store.enclosing_occurrence_range(claim, admitted_encoding)?;
        let own = store.occurrence_range(claim, admitted_encoding)?;
        // A SCIP enclosing range encloses its own occurrence. rust-analyzer instead gives a
        // same-document reference its target's definition range (#394), which encloses some
        // other span and says nothing about a call; that is no invocation witness.
        (span.start <= own.start && own.end <= span.end)
            .then(|| store.join_reserved(doc, span, semantic::JoinKind::Invocation, operation))
            .transpose()?
            // Owner ruling 4 (2026-10-30, #394): an enclosing range that does not exactly join
            // an invocation is treated as absent. A recursive rust-analyzer call's range is its
            // target's own definition, which encloses the reference but is no call.
            .filter(|join| join.status == semantic::JoinStatus::Exact)
    } else {
        None
    };
    Ok(invocation)
}

/// An occurrence that exactly joins a measured reference: assigns its roles, records its
/// targets as reference claims and emits or merges the reference row.
fn join_reference<S: JoinStore, I: DocumentJoinState, K: JoinSink>(
    store: &S,
    index: &mut I,
    out: &mut K,
    occurrence: Occurrence<'_>,
    targets: &Targets,
    role_sites: &mut Option<(native::DocumentKey, RoleSites, S::Operation)>,
    operation: &mut S::Operation,
) -> Result<bool> {
    let Occurrence {
        claim,
        doc,
        roles,
        reference,
        ..
    } = occurrence;
    let Targets {
        resolved,
        candidates,
        ..
    } = targets;
    let r = store
        .reference_of(doc, &reference.candidate_ids[0])?
        .context("missing indexed native reference")?;
    let declaration_site = roles & 1 != 0
        && store.has_declaration_name(doc, r.range.start, r.range.end, &r.spelling)?;
    let is_call = reference_is_call(store, doc, &r, occurrence.witness, operation)?;
    let mut assigned = assign_roles(
        store,
        index,
        occurrence,
        &r.range,
        declaration_site,
        is_call,
        role_sites,
        operation,
    )?;
    let accepted = !assigned.is_empty();
    if accepted {
        for target in resolved.iter().chain(candidates.iter()) {
            store.reserve_operation(operation, || staged::sizes::target(target))?;
            index.put_reference_claim(&r.id, &claim.captured_proof_id, target.clone())?;
        }
    }
    if !assigned.is_empty() {
        let reference = measured_reference(
            store,
            occurrence,
            &r,
            declaration_site,
            &assigned,
            role_sites
                .as_ref()
                .filter(|_| !declaration_site)
                .map(|(_, sites, _)| sites.syntax(&(r.range.start, r.range.end))),
            targets,
            operation,
        )?;
        store.reserve_operation(operation, || staged::sizes::reference(&reference))?;
        out.reference_claim(&claim.captured_proof_id, reference.clone())?;
        #[cfg(test)]
        complexity_work(|work| work.reference_map_lookups += 1);
        if let Some(slot) = out.reference_slot(&r.id)? {
            store.reserve_operation(operation, || out.reference_clone_bytes(slot))?;
            let mut prior = out.reference(slot)?;
            // A merged row cites the claim with the smallest fact digest, then proof ID: content,
            // never the artifact the proof ID names (#1490).
            let cited = store
                .proof(&prior.provenance_id)?
                .context("reference row without its proof")?;
            if (claim.fact_digest.as_str(), claim.captured_proof_id.as_str())
                < (cited.fact_digest.as_str(), prior.provenance_id.as_str())
            {
                store.reserve_operation(operation, || Ok(claim.captured_proof_id.len() as u64))?;
                prior.provenance_id = claim.captured_proof_id.clone();
            }
            assigned.extend(prior.roles.iter().copied());
            store.reserve_operation(operation, || {
                Ok((assigned.len() * std::mem::size_of::<semantic::Role>()) as u64)
            })?;
            prior.roles = assigned.into_iter().collect();
            if prior.roles.contains(&semantic::Role::Definition) {
                prior.site = semantic::ReferenceSite::Declaration;
            }
            out.put_reference(Some(slot), prior)?;
        } else {
            out.put_reference(None, reference)?;
        }
    }
    Ok(accepted)
}

/// Whether the witnessed call is the measured call at this reference.
fn reference_is_call<S: JoinStore>(
    store: &S,
    doc: &native::DocumentKey,
    r: &native::Reference,
    witness: Option<&semantic::Join>,
    operation: &mut S::Operation,
) -> Result<bool> {
    let is_call = match witness {
        Some(j) => store
            .calls_with_id(doc, &j.candidate_ids[0], operation)?
            .iter()
            .any(|c| {
                c.id == j.candidate_ids[0]
                    && *c.document == *doc
                    && c.owner_syntax_id == r.owner_syntax_id
                    && c.range.start <= r.range.start
                    && r.range.end <= c.range.end
                    && c.spelling.as_deref() == Some(&r.spelling)
                    && c.callee_range
                        .as_ref()
                        .is_none_or(|callee| callee == &r.range)
            }),
        None => false,
    };
    Ok(is_call)
}

/// Keeps the role sites of the document being joined: read once per run of occurrences of
/// one document, under an operation of their own.
fn cache_role_sites<S: JoinStore>(
    store: &S,
    doc: &native::DocumentKey,
    role_sites: &mut Option<(native::DocumentKey, RoleSites, S::Operation)>,
) -> Result<()> {
    if role_sites.as_ref().is_none_or(|(owner, _, _)| owner != doc) {
        let mut cache_operation = store.operation()?;
        store.reserve_operation(&mut cache_operation, || {
            staged::sizes::sum(&[
                std::mem::size_of::<native::DocumentKey>() as u64,
                staged::sizes::document(doc)?,
            ])
        })?;
        let sites = store.role_sites_reserved(doc, &mut cache_operation)?;
        *role_sites = Some((doc.clone(), sites, cache_operation));
    }
    Ok(())
}

/// The roles this occurrence gives the measured reference `r`.
#[allow(clippy::too_many_arguments)]
fn assign_roles<S: JoinStore, I: DocumentJoinState>(
    store: &S,
    index: &I,
    occurrence: Occurrence<'_>,
    range: &native::Range,
    declaration_site: bool,
    is_call: bool,
    role_sites: &mut Option<(native::DocumentKey, RoleSites, S::Operation)>,
    operation: &mut S::Operation,
) -> Result<BTreeSet<semantic::Role>> {
    let Occurrence {
        doc,
        symbol,
        roles,
        binding,
        ..
    } = occurrence;
    store.reserve_operation(operation, || {
        staged::sizes::map_entries::<semantic::Role, ()>(7)
    })?;
    let mut assigned = BTreeSet::new();
    if declaration_site {
        assigned.insert(semantic::Role::Definition);
    }
    let site = (range.start, range.end);
    cache_role_sites(store, doc, role_sites)?;
    let sites = &role_sites.as_ref().expect("role sites just cached").1;
    if roles & 2 != 0 && sites.imports.contains(&site) {
        assigned.insert(semantic::Role::Import);
    }
    if !declaration_site
        && sites.types.contains(&site)
        && index.only_type_use(doc, site.0, site.1, symbol)?
    {
        assigned.insert(semantic::Role::Type);
    }
    if roles & 4 != 0 {
        assigned.insert(semantic::Role::Write);
    }
    if is_call {
        assigned.insert(semantic::Role::Call);
    }
    if !declaration_site
        && roles & 4 == 0
        && roles & 2 == 0
        && (!assigned.contains(&semantic::Role::Type)
            || matches!(doc.language.as_str(), "javascript" | "typescript"))
    {
        assigned.insert(semantic::Role::Read);
    }
    if declaration_site
        && roles & 2 != 0
        && matches!(doc.language.as_str(), "javascript" | "typescript" | "rust")
        && binding.status == semantic::JoinStatus::Exact
        && store
            .declarations_with_id(doc, &binding.candidate_ids[0], operation)?
            .iter()
            .any(|d| {
                d.syntax_id == binding.candidate_ids[0]
                    && *d.document == *doc
                    && d.kind == "alias"
                    && d.name_range.as_ref() == Some(range)
            })
    {
        assigned.insert(semantic::Role::Alias);
    }
    Ok(assigned)
}

/// The reference row this occurrence claims for the measured reference `r`.
#[allow(clippy::too_many_arguments)]
fn measured_reference<S: JoinStore>(
    store: &S,
    occurrence: Occurrence<'_>,
    r: &native::Reference,
    declaration_site: bool,
    assigned: &BTreeSet<semantic::Role>,
    syntax: Option<semantic::ReferenceSyntax>,
    targets: &Targets,
    operation: &mut S::Operation,
) -> Result<semantic::Reference> {
    let Occurrence {
        revision_id,
        claim,
        doc,
        ..
    } = occurrence;
    let &Targets {
        resolution,
        ref resolved,
        ref candidates,
    } = targets;
    store.reserve_operation(operation, || {
        staged::sizes::sum(&[
            std::mem::size_of::<semantic::Reference>() as u64,
            r.id.len() as u64,
            r.owner_syntax_id.len() as u64,
            staged::sizes::document(doc)?,
            revision_id.len() as u64,
            r.spelling.len() as u64,
            r.lookup_key.len() as u64,
            (assigned.len() * std::mem::size_of::<semantic::Role>()) as u64,
            resolved
                .as_ref()
                .map_or(Ok(0), staged::sizes::target_payload)?,
            staged::sizes::targets(candidates)?,
            claim.captured_proof_id.len() as u64,
        ])
    })?;
    let reference = semantic::Reference {
        id: r.id.clone(),
        owner_syntax_id: r.owner_syntax_id.clone(),
        ordinal: r.ordinal,
        document: doc.clone(),
        revision_id: revision_id.to_owned(),
        range: r.range.clone(),
        spelling: r.spelling.clone(),
        lookup_key: r.lookup_key.clone(),
        site: if declaration_site {
            semantic::ReferenceSite::Declaration
        } else {
            semantic::ReferenceSite::Use
        },
        roles: assigned.iter().copied().collect(),
        resolution,
        declared_target: resolved.clone(),
        candidates: candidates.clone(),
        provenance_id: claim.captured_proof_id.clone(),
        syntax,
    };
    Ok(reference)
}

/// A use occurrence: its invocation and call joins, and the call binding when the witnessed
/// call is the measured call at its reference.
fn join_call<S: JoinStore, I: DocumentJoinState, K: JoinSink>(
    store: &S,
    index: &mut I,
    out: &mut K,
    occurrence: Occurrence<'_>,
    targets: Targets,
    operation: &mut S::Operation,
) -> Result<()> {
    let Occurrence {
        claim,
        doc,
        reference,
        call,
        invocation,
        witness,
        ..
    } = occurrence;
    let Targets {
        resolution,
        resolved,
        candidates,
    } = targets;
    let source = store.bytes_of(doc)?.context("missing occurrence source")?;
    if let Some(join) = invocation {
        out.join(&claim.captured_proof_id, join)?;
    }
    let selected = if call.status == semantic::JoinStatus::Exact {
        call
    } else {
        invocation
            .as_ref()
            .filter(|j| j.status == semantic::JoinStatus::Exact)
            .unwrap_or(call)
    };
    store.reserve_operation(operation, || staged::sizes::join(selected))?;
    let candidate = if call.status == semantic::JoinStatus::Exact {
        call.clone()
    } else if invocation
        .as_ref()
        .is_some_and(|j| j.status == semantic::JoinStatus::Exact)
    {
        invocation.as_ref().expect("exact invocation").clone()
    } else {
        call.clone()
    };
    out.join(&claim.captured_proof_id, call)?;
    if candidate.status == semantic::JoinStatus::Exact
        && reference.status == semantic::JoinStatus::Exact
        && witness.is_some_and(|j| j.candidate_ids == candidate.candidate_ids)
    {
        let actual = store.call_of(doc, &candidate.candidate_ids[0])?;
        let owning_references =
            store.references_with_id(doc, &reference.candidate_ids[0], operation)?;
        if let Some(actual) = actual.as_deref().filter(|c| {
            let primary = &reference.anchor.range;
            *c.document == *doc
                && c.range.start <= primary.start
                && primary.end <= c.range.end
                && c.callee_range.as_ref().is_none_or(|r| r == primary)
                && c.spelling.as_deref()
                    == source
                        .get(primary.start..primary.end)
                        .and_then(|b| std::str::from_utf8(b).ok())
                && owning_references.iter().any(|r| {
                    r.id == reference.candidate_ids[0]
                        && r.owner_syntax_id == c.owner_syntax_id
                        && r.range == *primary
                })
        }) {
            let dispatch =
                classify_dispatch(store, index, doc, actual, &source, &resolved, resolution)?;
            index.put_call_reference(&claim.captured_proof_id, &reference.candidate_ids[0])?;
            store.reserve_operation(operation, || {
                staged::sizes::sum(&[
                    (std::mem::size_of::<semantic::CallBinding>()
                        - std::mem::size_of::<semantic::Join>()) as u64,
                    candidate.candidate_ids[0].len() as u64,
                    claim.captured_proof_id.len() as u64,
                ])
            })?;
            out.put_call_binding(
                None,
                semantic::CallBinding {
                    call_id: Some(candidate.candidate_ids[0].clone()),
                    join: candidate,
                    resolution,
                    stale_target: resolved.as_ref().and_then(|t| {
                        matches!(t, semantic::Target::Internal { .. }).then_some(false)
                    }),
                    declared_target: resolved,
                    candidates,
                    dispatch,
                    possible_dispatch: vec![],
                    possible_dispatch_complete: false,
                    provenance_id: claim.captured_proof_id.clone(),
                },
            )?;
        }
    }
    Ok(())
}

/// How the measured call `actual` dispatches to its resolved target.
fn classify_dispatch<S: JoinStore, I: DocumentJoinState>(
    store: &S,
    index: &I,
    doc: &native::DocumentKey,
    actual: &native::Call,
    source: &[u8],
    resolved: &Option<semantic::Target>,
    resolution: semantic::Resolution,
) -> Result<semantic::Dispatch> {
    // #470: only an exact, resolved internal target of this language is classified. JavaScript
    // and TypeScript are one language (#2005), unless a JavaScript file stands beside the target's.
    let dispatch = match resolved {
        Some(semantic::Target::Internal {
            syntax_id,
            document,
            ..
        }) if resolution == semantic::Resolution::Resolved
            && crate::semantic_records::language_group(&doc.language)
                .contains(&document.language.as_str())
            && !(doc.language == "javascript"
                && document.language == "typescript"
                && has_javascript_twin(store, doc, &document.path)?) =>
        {
            match call_shape(&doc.language, actual, source) {
                CallShape::Other => semantic::Dispatch::Unknown,
                shape => call_dispatch(
                    &doc.language,
                    shape,
                    index
                        .target_callable(document, syntax_id)?
                        .called_from(document == doc),
                ),
            }
        }
        _ => semantic::Dispatch::Unknown,
    };
    Ok(dispatch)
}

pub(super) fn settle_join_references<S: JoinStore, I: DocumentJoinState, K: JoinSink>(
    store: &S,
    index: &mut I,
    out: &mut K,
) -> Result<()> {
    for slot in 0..out.reference_count() {
        let mut operation = store.operation()?;
        store.reserve_operation(&mut operation, || out.reference_clone_bytes(slot))?;
        let mut reference = out.reference(slot)?;
        // The row already cites its claim with the smallest fact digest (#1490); only the
        // claims' targets merge here.
        let (claims, _claims_reservation) = index.take_reference_claims(&reference.id)?;
        store.reserve_operation(&mut operation, || {
            staged::target_size::target_slots(claims.len())
        })?;
        let mut targets: Vec<_> = claims.into_iter().map(|(_, target)| target).collect();
        store.reserve_operation(&mut operation, || staged::target_size::sort(&targets))?;
        targets.sort_by_key(|target| {
            native_ids::canonical(&serde_json::to_value(target).expect("serializable target"))
        });
        targets.dedup();
        if targets.len() > 1 {
            reference.resolution = semantic::Resolution::Ambiguous;
            reference.declared_target = None;
            reference.candidates = targets;
        } else if let Some(target) = targets.pop() {
            reference.resolution = if matches!(target, semantic::Target::Internal { .. }) {
                semantic::Resolution::Resolved
            } else {
                semantic::Resolution::External
            };
            reference.declared_target = Some(target);
            reference.candidates.clear();
        }
        out.put_reference(Some(slot), reference)?;
    }
    for slot in 0..out.call_binding_count() {
        let mut operation = store.operation()?;
        store.reserve_operation(&mut operation, || out.call_binding_clone_bytes(slot))?;
        let mut binding = out.call_binding(slot)?;
        store.reserve_operation(&mut operation, || {
            index.call_reference_clone_bytes(&binding.provenance_id)
        })?;
        let reference_slot = match index.call_reference(&binding.provenance_id)? {
            Some(id) => {
                #[cfg(test)]
                complexity_work(|work| work.reference_map_lookups += 1);
                out.reference_slot(&id)?
            }
            None => None,
        };
        if let Some(slot_of_reference) = reference_slot {
            store.reserve_operation(&mut operation, || {
                out.reference_clone_bytes(slot_of_reference)
            })?;
            let reference = out.reference(slot_of_reference)?;
            binding.resolution = reference.resolution;
            let joined = std::mem::replace(&mut binding.declared_target, reference.declared_target);
            binding.candidates = reference.candidates;
            binding.stale_target = binding
                .declared_target
                .as_ref()
                .and_then(|t| matches!(t, semantic::Target::Internal { .. }).then_some(false));
            binding.dispatch = settled_dispatch(binding.dispatch, joined.as_ref(), &binding);
            out.put_call_binding(Some(slot), binding)?;
        }
    }
    Ok(())
}
