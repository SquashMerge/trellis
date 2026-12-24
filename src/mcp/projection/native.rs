//! Pure retained native DTO projection over frozen selected facts.
use super::*;
use crate::store::mcp_read::{McpIncomingWithLines, McpOutgoingWithLines};
use std::collections::BTreeSet;
use std::ops::Range;

/// `range` indexes the complete, already scoped relation and its aligned semantics.
/// Standalone tools keep their historical whole-answer semantic document labels.
/// Composite callers set `local_closure` and use full (`compact: false`) DTOs.
pub struct RetainedRows<'a> {
    pub range: Range<usize>,
    pub compact: bool,
    pub local_closure: bool,
    /// #1690: the relation's producer calls, which a section appends after its native rows. A
    /// standalone page counts its own stream's.
    pub producer_calls: u64,
    /// #1700: a standalone page's place in its relation (`Paging::Standalone`); `None` is
    /// the first page.
    pub paging: Option<Paging<'a>>,
    /// #1783: a `local_closure` page's place in its section's stream; `None` is an unpinned
    /// page of the native calls alone.
    pub section: Option<completeness::SectionPage>,
}

impl RetainedRows<'_> {
    fn page(&self, calls: usize) -> completeness::SectionPage {
        self.section.unwrap_or(completeness::SectionPage {
            offset: self.range.start,
            next: (self.range.end < calls).then_some(self.range.end),
            pinned: false,
        })
    }
}

/// Uncapped DTO rows, their evidence tables and labels. No transport fitting occurs here.
pub struct NativeProjection {
    pub data: Value,
    pub labels: Value,
}

/// The ordinary source DTO, also used for each complete retained source line.
pub fn source_value(result: &crate::store::mcp_read::McpSource) -> Value {
    json!({"path":result.path,"contentHash":result.content_hash,
        "startLine":result.start_line,"endLine":result.end_line,
        "byteRange":{"start":result.byte_start,"end":result.byte_end},
        "text":result.text,
        "evidence":{"evidenceTier":"syntax","semanticBasis":null,
            "freshness":"fresh","staleBecause":[]}})
}

impl NativeProjection {
    pub(super) fn envelope(
        self,
        id: &Value,
        pin: crate::model::IndexPin,
        root: &std::path::Path,
        catching_up: bool,
    ) -> Value {
        let mut envelope = self.labels;
        envelope["schemaVersion"] = json!(1);
        envelope["requestId"] = id.clone();
        envelope["workspace"] = json!(root);
        envelope["catchingUp"] = json!(catching_up);
        envelope["evidenceBasis"] = json!({
            "indexGeneration":pin.index_generation.to_string(),
            "indexRevision":pin.index_revision,
        });
        envelope["data"] = self.data;
        envelope
    }
}

fn retained_semantics(
    semantic: &crate::store::McpSemantic,
    selection: &RetainedRows,
    documents: BTreeSet<(String, String)>,
) -> crate::store::McpSemantic {
    crate::store::McpSemantic {
        calls: selection
            .range
            .clone()
            .map(|index| semantic.call(index).cloned())
            .collect(),
        documents: semantic
            .documents
            .iter()
            .filter(|status| {
                !selection.local_closure
                    || documents.contains(&(status.language.clone(), status.path.clone()))
            })
            .cloned()
            .collect(),
        producer_id: semantic.producer_id.clone(),
        note: semantic.note.clone(),
    }
}

/// Full noncompact declaration values and their section-local evidence closure.
/// An empty retained page has no documents or proofs. Bulk declarations can retain
/// whole searched-scope incompleteness using the frozen inventory's native tuple counts.
pub fn declaration_rows(
    rows: &[&crate::store::mcp_read::McpDeclarationWithLines],
    tiers: &Tiers,
    scope: Option<&[[u64; 5]; 5]>,
) -> Result<NativeProjection, &'static str> {
    let (documents, refs) = document_table(rows.iter().map(|row| &row.source.document))?;
    let mut declarations = Vec::new();
    let mut coverage = std::collections::BTreeMap::new();
    let mut provenance = std::collections::BTreeMap::new();
    for row in rows {
        let doc = document_ref(&refs, &row.source.document)
            .ok_or("store_unavailable: declaration document ref")?;
        declarations
            .push(declaration_value(row, doc).ok_or("store_unavailable: declaration value")?);
        for c in &row.selected.coverage {
            coverage.insert(
                (
                    c.producer_id.clone(),
                    language_rank(&c.language),
                    c.source_set_id.clone(),
                    c.document_path.clone(),
                    c.revision_id.clone(),
                ),
                c,
            );
        }
        for proof in &row.selected.provenance {
            if provenance
                .insert(&proof.id, proof)
                .is_some_and(|previous| previous != proof)
            {
                return Err("store_unavailable: conflicting declaration proof");
            }
        }
    }
    let coverage: Vec<_> = coverage.into_values().collect();
    // #1674: a declaration's own record is incomplete only where its document may have left
    // unrecorded source unmeasured; a listing also keeps its whole scope's coverage.
    let mut syntax: Vec<_> = coverage
        .iter()
        .filter(|c| record_incomplete(c))
        .map(|c| c.language.as_str())
        .collect();
    if let Some(scope) = scope {
        syntax.extend(scope_incomplete(scope));
    }
    let mut warnings: Vec<_> = coverage_incomplete(&syntax, &[]).into_iter().collect();
    let languages: Vec<_> = rows
        .iter()
        .map(|row| row.selected.declaration.document.language.as_str())
        .collect();
    if !rows.is_empty() {
        warnings.extend(syntax_only(tiers, languages.iter().copied()));
    }
    Ok(NativeProjection {
        data: json!({"declarations":declarations,"documents":documents,
            "coverage":coverage,"provenance":provenance.into_values().collect::<Vec<_>>()}),
        labels: json!({"warnings":warnings,"semanticStatus":semantic_status(tiers, languages),
            "partial":!syntax.is_empty(),"truncated":false,"truncationReason":null}),
    })
}

/// Build full call DTOs and exactly the retained call/shown-hint closure, with refs
/// re-interned from zero. `shown` is aligned to the retained range, not the full relation.
pub fn outgoing_rows(
    facts: &McpOutgoingWithLines,
    semantic: &crate::store::McpSemantic,
    tiers: &Tiers,
    selection: RetainedRows,
    shown: &[usize],
) -> Result<NativeProjection, &'static str> {
    if !selection.local_closure && selection.range.start != 0 {
        return Err("store_unavailable: standalone projection requires a prefix");
    }
    let calls = facts
        .calls
        .get(selection.range.clone())
        .ok_or("range_too_large: retained outgoing range")?;
    if shown.len() != calls.len()
        || calls.iter().zip(shown).any(|(call, shown)| {
            *shown > call.selected.candidates.len() || *shown > call.candidate_documents.len()
        })
    {
        return Err("store_unavailable: retained hint range");
    }
    let documents = std::iter::once(&facts.owner.source.document)
        .chain(calls.iter().zip(shown).flat_map(|(call, shown)| {
            std::iter::once(&call.source.document).chain(call.candidate_documents[..*shown].iter())
        }))
        .map(|version| {
            (
                version.document.language.clone(),
                version.document.path.clone(),
            )
        })
        .collect();
    let whole_semantic = semantic;
    let semantic = retained_semantics(semantic, &selection, documents);
    // The shared builder distinguishes byte cuts from a requested native limit.
    // Preserve standalone byte-cut labels; composite callers disclose their cursor separately.
    let count = calls.len();
    let envelope = if selection.local_closure {
        let retained = McpOutgoingWithLines {
            owner: facts.owner.clone(),
            calls: calls.to_vec(),
            has_more: facts.has_more || selection.range.end < facts.calls.len(),
            external_omitted: facts.external_omitted,
            external_unproven: facts.external_unproven,
            unmeasured: facts.unmeasured.clone(),
            before: None,
            end: None,
            left_out: facts.left_out,
        };
        let page = selection.page(facts.calls.len());
        let sites = outgoing_sites(
            whole_semantic,
            page.counted(selection.range.clone(), facts.calls.len()),
        );
        project_outgoing(
            &retained,
            &semantic,
            tiers,
            selection.compact,
            count,
            shown,
            Paging::Section(completeness::Section {
                page,
                sites,
                producer_calls: selection.producer_calls,
            }),
        )?
    } else {
        // Keep the complete relation's length for the legacy response_bytes distinction.
        project_outgoing(
            facts,
            &semantic,
            tiers,
            selection.compact,
            count,
            shown,
            selection.paging.unwrap_or(Paging::FIRST),
        )?
    };
    Ok(envelope)
}

/// The callers a virtual ranked scan left out, as `McpNativeIncoming` counts them.
#[derive(Clone, Copy, Debug, Default)]
pub struct IncomingOmitted {
    /// #724: proven bound to another declaration.
    pub bound_elsewhere: u64,
    /// #1638: a binding that names another target without proof (`pointsElsewhere`).
    pub points_elsewhere: u64,
    /// #1674: of those, the callers whose binding does not prove another target.
    pub points_elsewhere_unproven: u64,
}

/// Incoming page counts describe emitted rows only. The separate #724 and #1638 virtual
/// scan counts are supplied from `McpNativeIncoming` before frame cuts.
pub fn incoming_rows(
    facts: &McpIncomingWithLines,
    semantic: &crate::store::McpSemantic,
    tiers: &Tiers,
    selection: RetainedRows,
    omitted: IncomingOmitted,
) -> Result<NativeProjection, &'static str> {
    if !selection.local_closure && selection.range.start != 0 {
        return Err("store_unavailable: standalone projection requires a prefix");
    }
    let calls = facts
        .calls
        .get(selection.range.clone())
        .ok_or("range_too_large: retained incoming range")?;
    let documents = std::iter::once(&facts.selected.source.document)
        .chain(calls.iter().map(|call| &call.source.document))
        .map(|version| {
            (
                version.document.language.clone(),
                version.document.path.clone(),
            )
        })
        .collect();
    let whole_semantic = semantic;
    let semantic = retained_semantics(semantic, &selection, documents);
    let count = calls.len();
    let envelope = if selection.local_closure {
        let retained = McpIncomingWithLines {
            selected: facts.selected.clone(),
            calls: calls.to_vec(),
            same_name_declarations: facts.same_name_declarations,
            scope: facts.scope,
            has_more: facts.has_more || selection.range.end < facts.calls.len(),
            bound_elsewhere_omitted: omitted.bound_elsewhere,
            points_elsewhere_omitted: omitted.points_elsewhere,
            points_elsewhere_unproven: omitted.points_elsewhere_unproven,
            unmeasured: facts.unmeasured.clone(),
            before: None,
            end: None,
        };
        let page = selection.page(facts.calls.len());
        let sites = incoming_sites(
            facts,
            whole_semantic,
            page.counted(selection.range.clone(), facts.calls.len()),
        );
        project_incoming(
            &retained,
            &semantic,
            tiers,
            selection.compact,
            count,
            Paging::Section(completeness::Section {
                page,
                sites,
                producer_calls: selection.producer_calls,
            }),
        )?
    } else {
        project_incoming(
            facts,
            &semantic,
            tiers,
            selection.compact,
            count,
            selection.paging.unwrap_or(Paging::FIRST),
        )?
    };
    Ok(envelope)
}
