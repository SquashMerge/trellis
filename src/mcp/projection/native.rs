//! Pure retained native DTO projection over frozen selected facts.
use super::*;
use crate::store::mcp_read::{McpIncomingWithLines, McpOutgoingWithLines};
use std::collections::BTreeSet;
use std::ops::Range;

/// `range` indexes the complete, already scoped relation and its aligned semantics.
pub struct RetainedRows {
    pub range: Range<usize>,
    /// #1690: the relation's producer calls, which a section appends after its native rows.
    pub producer_calls: u64,
    /// #1783: the page's place in its section's stream; `None` is an unpinned page of the
    /// native calls alone.
    pub section: Option<completeness::SectionPage>,
}

impl RetainedRows {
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
            .filter(|status| documents.contains(&(status.language.clone(), status.path.clone())))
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
    let retained = McpOutgoingWithLines {
        owner: facts.owner.clone(),
        calls: calls.to_vec(),
        has_more: facts.has_more || selection.range.end < facts.calls.len(),
        unmeasured: facts.unmeasured.clone(),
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
        shown,
        completeness::Section {
            page,
            sites,
            unproven_bindings: Default::default(),
            producer_calls: selection.producer_calls,
        },
    )
}

/// The callers a virtual ranked scan left out, as `McpNativeIncoming` counts them.
#[derive(Clone, Copy, Debug, Default)]
pub struct IncomingOmitted {
    /// #724: proven bound to another declaration.
    pub bound_elsewhere: u64,
    /// #1638: a binding that names another target without proof (`pointsElsewhere`).
    pub points_elsewhere: u64,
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
    let retained = McpIncomingWithLines {
        selected: facts.selected.clone(),
        calls: calls.to_vec(),
        same_name_declarations: facts.same_name_declarations,
        scope: facts.scope,
        has_more: facts.has_more || selection.range.end < facts.calls.len(),
        bound_elsewhere_omitted: omitted.bound_elsewhere,
        points_elsewhere_omitted: omitted.points_elsewhere,
        unmeasured: facts.unmeasured.clone(),
    };
    let page = selection.page(facts.calls.len());
    let (bound, unproven_bindings) = incoming_sites(
        facts,
        whole_semantic,
        page.counted(selection.range.clone(), facts.calls.len()),
    );
    project_incoming(
        &retained,
        &semantic,
        tiers,
        completeness::Section {
            page,
            sites: (bound, unproven_bindings.sum()),
            unproven_bindings,
            producer_calls: selection.producer_calls,
        },
    )
}
