//! Closed MCP wire projection; no Store admission occurs in this layer.
use serde_json::{Value, json};

pub mod completeness;
pub mod native;

use crate::store::mcp_read::McpProducerReference;
use std::collections::BTreeMap;

/// The producer rows a page or sample lists (#1690): its producer calls and its producer
/// references, each with the proofs its own rows need.
#[derive(Default)]
pub(super) struct ReferencePage {
    pub calls: ProducerRows,
    pub references: ProducerRows,
}

#[derive(Default)]
pub(super) struct ProducerRows {
    pub items: Vec<Value>,
    pub provenance: BTreeMap<String, Value>,
}

impl ProducerRows {
    fn sidecar(&self, total: usize) -> Value {
        json!({"total":total,"omitted":total - self.items.len(),"items":self.items,
            "provenance":self.provenance.values().collect::<Vec<_>>()})
    }

    /// A standalone page's producer call counters and proofs; its rows are in the call list,
    /// and compact rows carry no proof.
    fn counters(&self, total: usize, compact: bool) -> Value {
        let mut value = self.sidecar(total);
        if let Some(fields) = value.as_object_mut() {
            fields.remove("items");
            if compact {
                fields.remove("provenance");
            }
        }
        value
    }
}

impl ReferencePage {
    pub fn push(
        &mut self,
        reference: &McpProducerReference,
        subject: Option<&str>,
    ) -> Result<(), &'static str> {
        let fact = &reference.fact;
        let proof = &reference.provenance;
        if fact.provenance_id != proof.id {
            return Err("store_unavailable: reference proof mismatch");
        }
        let mut row = json!({"document":fact.document,"revisionId":fact.revision_id,
            "range":fact.range,"targetDocument":fact.target_document,
            "targetSyntaxId":fact.target_syntax_id,"ownerSyntaxId":fact.owner_syntax_id,
            "use":fact.use_kind,"provenanceId":proof.id,"projection":reference.projection});
        if let Some(expansion) = &fact.expansion {
            row["expansion"] = json!(expansion);
        }
        let rows = if reference.is_call() {
            producer_call(&mut row, reference)?;
            &mut self.calls
        } else {
            row["roles"] = json!(fact.roles);
            &mut self.references
        };
        if let Some(origin) = reference.origin {
            row["origin"] = json!(origin);
        }
        if let Some(subject) = subject {
            row["subjectSyntaxId"] = json!(subject);
        }
        let value = json!(proof);
        match rows.provenance.entry(proof.id.clone()) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(value);
            }
            std::collections::btree_map::Entry::Occupied(entry) if *entry.get() != value => {
                return Err("store_unavailable: conflicting reference proofs");
            }
            _ => {}
        }
        rows.items.push(row);
        Ok(())
    }
}

/// #1690: the fields a producer call adds to a producer row: where it is, what it spells and,
/// for callers, who calls. It is producer evidence, never a native call: it has no call ID,
/// ordinal, binding or binding match.
fn producer_call(row: &mut Value, call: &McpProducerReference) -> Result<(), &'static str> {
    let site = call
        .site
        .as_ref()
        .ok_or("store_unavailable: producer call without its site")?;
    row["evidenceTier"] = json!("producer");
    row["freshness"] = json!(
        call.projection
            .as_ref()
            .map_or(call.provenance.freshness, |projection| projection
                .effective_freshness(call.provenance.freshness))
    );
    row["lines"] = site.lines.map_or(
        Value::Null,
        |lines| json!({"start":lines.start,"end":lines.end}),
    );
    row["calleeText"] = json!(site.callee_text);
    if site.callee_text_truncated {
        row["calleeTextTruncated"] = json!(true);
    }
    if let Some(caller) = &site.caller {
        row["callerLookupKey"] = json!(caller.lookup_key);
        row["callerRole"] = json!(caller.role);
    }
    // #1852: the call runs in a closure; a caller's key is its nearest named function's.
    if site.in_closure {
        row["inClosure"] = json!(true);
    }
    // #1852: the call is written in a macro call, as a native row in one is.
    let expansion = &row["expansion"];
    if expansion["origin"] == "source" && expansion["trigger"]["kind"] == "macroInvocation" {
        row["inMacro"] = json!(true);
    }
    Ok(())
}

/// #1690: a compact producer call, beside the compact native rows: its location, callee text
/// and expansion, with its caller's key (the caller's syntax ID without one) or its target.
/// It writes every value out, so a list's `defaults` never apply to it.
pub(super) fn compact_producer_call(row: &Value) -> Value {
    let document = &row["document"];
    let mut slim = json!({"path":document["path"],"sourceSetId":document["sourceSetId"],
        "language":document["language"],"line":row["lines"]["start"],
        "calleeText":row["calleeText"],"evidenceTier":row["evidenceTier"],"use":row["use"],
        "freshness":row["freshness"]});
    for field in ["calleeTextTruncated", "origin", "inMacro", "inClosure"] {
        if let Some(value) = row.get(field) {
            slim[field] = value.clone();
        }
    }
    if let Some(key) = row.get("callerLookupKey") {
        slim["callerLookupKey"] = if key.is_null() {
            row["ownerSyntaxId"].clone()
        } else {
            key.clone()
        };
        slim["callerRole"] = row["callerRole"].clone();
    } else {
        let target = &row["targetDocument"];
        slim["target"] = json!({"kind":"internal","syntaxId":row["targetSyntaxId"],
            "path":target["path"],"sourceSetId":target["sourceSetId"],
            "language":target["language"]});
    }
    slim["expansion"] = json!({"origin":row["expansion"]["origin"],
        "trigger":row["expansion"]["trigger"]["kind"]});
    slim
}

/// #1690: mark the gap candidates that are one of the answer's producer calls. An unmarked
/// candidate says nothing about whether it is one.
pub(super) fn mark_candidate_calls(
    completeness: Option<&mut Value>,
    calls: &std::collections::BTreeSet<(String, u64)>,
) {
    if calls.is_empty() {
        return;
    }
    for row in completeness
        .and_then(|completeness| completeness.get_mut("gapCandidates"))
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
        .filter(|row| row["cause"] == "name")
    {
        if let (Some(path), Some(line)) = (row["path"].as_str(), row["line"].as_u64())
            && calls.contains(&(path.to_owned(), line))
        {
            row["producerCall"] = json!(true);
        }
    }
}

/// Producer calls and producer references of a relation, over every subject.
fn segment_totals(relation: &crate::store::mcp_read::McpReferenceRelation) -> (usize, usize) {
    let calls = relation.call_totals.iter().sum();
    (calls, relation.totals.iter().sum::<usize>() - calls)
}

fn frame_fits(name: &str, envelope: &Value, modern: bool, cap: usize) -> bool {
    let frame = json!({"jsonrpc":"2.0","id":envelope["requestId"],
        "result":super::tools::result(name, envelope.clone(), modern)});
    serde_json::to_vec(&frame).is_ok_and(|bytes| bytes.len() < cap)
}

fn fits_with_reference_reservation(name: &str, envelope: &Value, modern: bool, cap: usize) -> bool {
    // Reserve all punctuation, field names and worst-case wire-safe counters before
    // choosing a native prefix. Actual counts must not feed back into that choice.
    let mut envelope = envelope.clone();
    let max = super::wire::SAFE_INTEGER;
    let empty = json!({"total":max,"omitted":max,"items":[],"provenance":[]});
    envelope["data"]["producerCalls"] = empty.clone();
    envelope["data"]["references"] = empty;
    envelope["data"]["referenceCoverage"] = completeness::reference_coverage(max as u64);
    frame_fits(name, &envelope, modern, cap)
}

fn empty_reference_sidecar(mut envelope: Value, compact: bool) -> Value {
    let empty = ProducerRows::default();
    envelope["data"]["producerCalls"] = empty.counters(0, compact);
    envelope["data"]["references"] = empty.sidecar(0);
    envelope["data"]["referenceCoverage"] = completeness::reference_coverage(0);
    envelope
}

pub(super) fn with_references(
    name: &str,
    mut envelope: Value,
    modern: bool,
    relation: &crate::store::mcp_read::McpReferenceRelation,
    subjects: Option<&[&crate::native_records::Declaration]>,
) -> Result<Value, &'static str> {
    let (calls, references) = segment_totals(relation);
    envelope["data"]["referenceCoverage"] =
        completeness::reference_coverage(relation.unmeasured.documents);
    let mut page = ReferencePage::default();
    envelope["data"]["producerCalls"] = page.calls.sidecar(calls);
    envelope["data"]["references"] = page.references.sidecar(references);
    for (index, group) in relation.groups.iter().enumerate() {
        let subject = subjects.map(|subjects| subjects[index].syntax_id.as_str());
        for reference in group {
            page.push(reference, subject)?;
            let (field, sidecar) = if reference.is_call() {
                ("producerCalls", page.calls.sidecar(calls))
            } else {
                ("references", page.references.sidecar(references))
            };
            let previous = std::mem::replace(&mut envelope["data"][field], sidecar);
            if !frame_fits(name, &envelope, modern, super::wire::RESPONSE_BYTES) {
                envelope["data"][field] = previous;
                return Ok(envelope);
            }
        }
    }
    Ok(envelope)
}

/// #1690: the most producer reference rows a call graph's sample reads. A sample row is
/// far larger than 128 bytes, so no sample that fits the response cap holds more.
pub(super) const GRAPH_REFERENCE_ROWS: usize = super::wire::RESPONSE_BYTES / 128;

/// #1690 (D4): a call graph's pinned per-subject handoff to the standalone tool of its
/// direction. `arguments` are those every subject shares: `segment:"producer"`, the answer's
/// basis and the scope arguments the standalone tool admits; `broadened` names the graph
/// filters it cannot express, under which every subject restarts at offset 0.
pub(super) struct Handoff {
    pub tool: &'static str,
    pub arguments: serde_json::Map<String, Value>,
    pub broadened: Vec<&'static str>,
}

impl Handoff {
    /// The handoff of a graph asked with `args` in `direction` and answered at `basis`, or
    /// `None` if its arguments would not be admitted by the standalone tool.
    pub(super) fn new(
        args: &serde_json::Map<String, Value>,
        direction: crate::graph_query::GraphDirection,
        basis: crate::model::IndexPin,
        include_tests: bool,
    ) -> Option<Self> {
        let tool = match direction {
            crate::graph_query::GraphDirection::Callers => "trellis_incoming_calls",
            crate::graph_query::GraphDirection::Callees => "trellis_outgoing_calls",
        };
        let mut arguments = serde_json::Map::new();
        arguments.insert("schemaVersion".into(), json!(1));
        arguments.insert("segment".into(), json!("producer"));
        arguments.insert(
            "expectedBasis".into(),
            json!({"indexGeneration":basis.index_generation.to_string(),
                "indexRevision":basis.index_revision}),
        );
        for field in ["semanticProducerId", "workspace"] {
            if let Some(value) = args.get(field).filter(|value| value.is_string()) {
                arguments.insert(field.into(), value.clone());
            }
        }
        let mut broadened = Vec::new();
        if args.contains_key("app") {
            broadened.push("app");
        }
        if !include_tests {
            broadened.push("includeTests");
        }
        // Only arguments the standalone tool admits are handed off.
        let mut probe = arguments.clone();
        probe.insert(
            "symbolId".into(),
            json!("sid:v1:00000000000000000000000000000000"),
        );
        probe.insert("offset".into(), json!(super::wire::SAFE_INTEGER));
        super::tools::validate(tool, Some(&Value::Object(probe))).ok()?;
        Some(Self {
            tool,
            arguments,
            broadened,
        })
    }

    fn value(&self, subjects: Vec<Value>, restart: Option<u64>) -> Value {
        json!({"tool":self.tool,"arguments":self.arguments,"broadened":self.broadened,
            "subjects":subjects,"restartFromNode":restart})
    }

    /// The header reserved before a graph's native fit: no subjects yet, and the restart
    /// index at its widest.
    pub(super) fn reserve(&self) -> Value {
        self.value(Vec::new(), Some(super::wire::SAFE_INTEGER as u64))
    }
}

/// #1690 (D4): a call graph's sample of producer calls and references, and its handoff. Each retained
/// subject with producer rows gets a handoff entry, fitted in subject order at worst-case
/// digits before any sample row; the sample fills the bytes left; then each entry takes its
/// real offset, and entries whose subject the sample emitted whole are dropped. Subjects
/// whose entries did not fit restart at `restartFromNode`, the index in `data.result.nodes`
/// from which every returned node is handed off at offset 0.
pub(super) fn with_graph_references(
    mut envelope: Value,
    modern: bool,
    relation: &crate::store::mcp_read::McpReferenceRelation,
    subjects: &[&crate::native_records::Declaration],
    handoff: &Handoff,
) -> Result<Value, &'static str> {
    const NAME: &str = "trellis_call_graph";
    let nodes: std::collections::BTreeMap<String, u64> = envelope["data"]["result"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .filter_map(|(index, node)| {
            Some((
                node["declaration"]["syntaxId"].as_str()?.to_owned(),
                index as u64,
            ))
        })
        .collect();
    let widest = super::wire::SAFE_INTEGER;
    let mut entries = Vec::new();
    let mut restart = None;
    // The sample's counters and coverage take their real values before any entry is fitted.
    let (calls, references) = segment_totals(relation);
    envelope["data"]["producerCalls"] = ProducerRows::default().sidecar(calls);
    envelope["data"]["references"] = ProducerRows::default().sidecar(references);
    envelope["data"]["referenceCoverage"] =
        completeness::reference_coverage(relation.unmeasured.documents);
    envelope["data"]["producerHandoff"] = handoff.reserve();
    for (index, subject) in subjects.iter().enumerate() {
        if relation.totals.get(index).copied().unwrap_or(0) == 0 {
            continue;
        }
        entries.push(json!({"symbolId":subject.syntax_id,"offset":widest,"total":widest}));
        envelope["data"]["producerHandoff"]["subjects"] = json!(entries);
        if !frame_fits(NAME, &envelope, modern, super::wire::RESPONSE_BYTES) {
            entries.pop();
            envelope["data"]["producerHandoff"]["subjects"] = json!(entries);
            restart = Some(
                *nodes
                    .get(&subject.syntax_id)
                    .ok_or("store_unavailable: handoff subject not returned")?,
            );
            break;
        }
    }
    let mut envelope = with_references(NAME, envelope, modern, relation, Some(subjects))?;
    let mut emitted = std::collections::BTreeMap::<&str, usize>::new();
    for item in ["producerCalls", "references"]
        .into_iter()
        .filter_map(|field| envelope["data"][field]["items"].as_array())
        .flatten()
    {
        if let Some(subject) = item["subjectSyntaxId"].as_str() {
            *emitted.entry(subject).or_default() += 1;
        }
    }
    let mut kept = Vec::new();
    for (index, subject) in subjects.iter().enumerate() {
        if kept.len() == entries.len() {
            break;
        }
        let total = relation.totals.get(index).copied().unwrap_or(0);
        if total == 0 {
            continue;
        }
        let shown = emitted
            .get(subject.syntax_id.as_str())
            .copied()
            .unwrap_or(0);
        // A subject's emitted rows are a prefix of its standalone stream only when no
        // graph filter narrowed them, and no other subject has some of its rows: a root
        // closure has its outgoing ones, which its function's stream also holds (#1855).
        let shares = subjects.iter().any(|closure| {
            handoff.tool == "trellis_outgoing_calls"
                && crate::closures::is_closure(closure)
                && closure.syntax_id != subject.syntax_id
                && closure.document == subject.document
                && subject.range.start <= closure.range.start
                && closure.range.end <= subject.range.end
        });
        let offset = if handoff.broadened.is_empty() && !shares {
            shown
        } else {
            0
        };
        kept.push(
            (shown < total)
                .then(|| json!({"symbolId":subject.syntax_id,"offset":offset,"total":total})),
        );
    }
    let value = handoff.value(kept.into_iter().flatten().collect(), restart);
    envelope["data"]["producerHandoff"] = value;
    Ok(envelope)
}

/// Build refs from precisely the items that survive the wire byte budget.
type DocumentKey = (usize, String, String, String);
fn document_key(version: &crate::store::mcp_read::McpDocumentVersion) -> DocumentKey {
    (
        language_rank(&version.document.language),
        version.document.source_set_id.clone(),
        version.document.path.clone(),
        version.revision_id.clone(),
    )
}
fn document_table<'a>(
    versions: impl IntoIterator<Item = &'a crate::store::mcp_read::McpDocumentVersion>,
) -> Result<(Vec<Value>, std::collections::BTreeMap<DocumentKey, usize>), &'static str> {
    let mut unique = std::collections::BTreeMap::new();
    for version in versions {
        let key = document_key(version);
        if let Some(existing) = unique.insert(key.clone(), version)
            && existing != version
        {
            return Err("store_unavailable: conflicting document versions");
        }
    }
    let mut refs = std::collections::BTreeMap::new();
    let mut documents = Vec::new();
    for (key, version) in unique {
        let index = documents.len();
        refs.insert(key, index);
        documents.push(json!({"ref":index,"document":version.document,
            "revisionId":version.revision_id,"contentHash":version.content_hash,
            "provenanceId":version.provenance_id}));
    }
    Ok((documents, refs))
}
fn document_ref(
    refs: &std::collections::BTreeMap<DocumentKey, usize>,
    version: &crate::store::mcp_read::McpDocumentVersion,
) -> Option<usize> {
    refs.get(&document_key(version)).copied()
}

/// Semantic tiers per language in #22 order (#528); the default is syntax only everywhere.
pub type Tiers = [crate::store::LanguageTier; 5];

/// Native tuple counts per language with each language's semantic tier, as describe reads them.
pub type LanguageCounts = ([[u64; 5]; 5], Tiers);

fn counts(row: &[u64; 5]) -> Value {
    json!({"selected":row[0],"complete":row[1],"partial":row[2],"failed":row[3],"unselected":row[4]})
}

/// How many of a language's projected documents (#620) are in each read status (#930):
/// counts only, so a row stays small however many documents are catching up.
fn document_status(tier: &crate::store::LanguageTier) -> Value {
    use crate::model::SemanticStatus;
    let mut counts = [0u64; 3];
    for document in &tier.documents {
        counts[match document.projection.semantic_status {
            SemanticStatus::OlderBasis => 0,
            SemanticStatus::CatchingUp => 1,
            SemanticStatus::NeedsReimport => 2,
        }] += 1;
    }
    json!({"olderBasis":counts[0],"catchingUp":counts[1],"needsReimport":counts[2]})
}

/// The five `LanguageStatus` rows, in #22 language order, from per-language native
/// tuple counts [selected, complete, partial, failed, unselected] and each language's
/// selected imported evidence (#528). `nativeCoverageTier` and `coverage` describe the
/// native syntax tuples; `semantic` separately reports the selected producer, its
/// freshness and its tuple counts, with `available` true when it is selected, fresh and
/// covers at least one document. Partial coverage of either stays visible. `sites` counts
/// the language's measured calls by selected binding, with the opaque-construct skips (#1637).
fn language_status(rows: &[[u64; 5]; 5], tiers: &Tiers) -> Vec<Value> {
    crate::semantic_evidence::LANGUAGE_ORDER
        .into_iter()
        .zip(rows)
        .zip(tiers)
        .map(|((language, row), tier)| {
            json!({"language":language,"nativeCoverageTier":"syntax","coverage":counts(row),
            "semantic":{"available":tier.semantic(),"producerId":tier.producer_id,
                "freshness":if tier.freshness.is_empty() {"unavailable"} else {tier.freshness},
                "coverage":counts(&tier.counts),"note":tier.note,"reimport":tier.reimport,
                "documentStatus":document_status(tier),"sites":tier.sites}})
        })
        .collect()
}

/// Describe's `LanguageStatus` rows: each semantic block also says why its partial tuples
/// are partial (#520), or `null` when none is. Their unsupported occurrences are the row's
/// `sites.opaqueSkips` (#1637), so the reasons leave them out.
fn describe_language_status(rows: &[[u64; 5]; 5], tiers: &Tiers) -> Vec<Value> {
    let mut languages = language_status(rows, tiers);
    for (status, tier) in languages.iter_mut().zip(tiers) {
        status["semantic"]["partialReasons"] =
            tier.partial_reasons
                .as_ref()
                .map_or(Value::Null, |summary| {
                    let mut reasons = json!(summary.partial_reasons);
                    // #1637: the row's `sites.opaqueSkips` carries the occurrences.
                    if let Some(reasons) = reasons.as_object_mut() {
                        reasons.remove("unsupportedOccurrences");
                    }
                    reasons["summary"] = json!(summary.summary);
                    reasons
                });
    }
    languages
}

const LANGUAGES: [&str; 5] = crate::semantic_evidence::LANGUAGE_ORDER;

/// Sort rank of a document language in #22 order; an unknown language sorts last.
fn language_rank(language: &str) -> usize {
    crate::semantic_evidence::language_order(language).unwrap_or(LANGUAGES.len())
}

/// The `syntaxOnly` warning for `languages` (#528). It says the answer itself is
/// syntax-derived and names the languages without selected fresh semantic evidence; it is
/// dropped when every one has it, since `scopeCoverage` then reports that evidence. An
/// empty set (nothing to attribute) keeps the plain warning.
fn syntax_only<'a>(tiers: &Tiers, languages: impl IntoIterator<Item = &'a str>) -> Option<Value> {
    let languages: std::collections::BTreeSet<&str> = languages.into_iter().collect();
    if languages.is_empty() {
        return Some(
            json!({"code":"syntaxOnly","message":"This answer is syntax-derived","provenanceId":null}),
        );
    }
    let syntax: Vec<&str> = LANGUAGES
        .into_iter()
        .zip(tiers)
        .filter(|(language, tier)| languages.contains(language) && !tier.semantic())
        .map(|(language, _)| language)
        .collect();
    (!syntax.is_empty()).then(|| {
        json!({"code":"syntaxOnly","message":format!("This answer is syntax-derived; no fresh semantic evidence is selected for {}", syntax.join(", ")),"provenanceId":null})
    })
}

/// The one aggregate `coverageIncomplete` warning (warnings-v1), or none when both tiers
/// are complete. #980: its message names each incomplete tier and that tier's languages in
/// #22 order, so a partial scope in a language the answer does not return says where it is.
fn coverage_incomplete(syntax: &[&str], semantic: &[&str]) -> Option<Value> {
    let named = |tier: &str, languages: &[&str]| {
        let languages: std::collections::BTreeSet<(usize, &str)> = languages
            .iter()
            .map(|language| (language_rank(language), *language))
            .collect();
        (!languages.is_empty()).then(|| {
            let names: Vec<&str> = languages.into_iter().map(|(_, name)| name).collect();
            format!("{tier} coverage is incomplete for {}", names.join(", "))
        })
    };
    let parts: Vec<String> = [named("syntax", syntax), named("semantic", semantic)]
        .into_iter()
        .flatten()
        .collect();
    (!parts.is_empty()).then(|| {
        json!({"code":"coverageIncomplete","message":format!("Selected {}", parts.join("; selected ")),"provenanceId":null})
    })
}

/// #1674: whether a returned declaration's own record could be incomplete. Its facts are
/// measured from its own syntax, and a recorded opaque Rust token tree (a macro or attribute)
/// removes none of them, so only a tuple that may have left unrecorded source unmeasured
/// counts: parser recovery, walk bounds, a kept file module, or a failed tuple.
fn record_incomplete(coverage: &crate::native_evidence::Coverage) -> bool {
    coverage.selected
        && (coverage.state == "failed"
            || coverage.state == "partial"
                && coverage.diagnostic.as_deref()
                    != Some(crate::store::unmeasured::OPAQUE_ONLY_DIAGNOSTIC))
}

/// The languages of a searched scope (#156) with a selected partial or failed native tuple.
fn scope_incomplete(scope: &[[u64; 5]; 5]) -> Vec<&'static str> {
    LANGUAGES
        .into_iter()
        .zip(scope)
        .filter(|(_, row)| row[2] != 0 || row[3] != 0)
        .map(|(language, _)| language)
        .collect()
}

/// `semanticStatus` (#660): each of the answer's languages whose evidence is still catching
/// up or needs re-import, from the same committed per-language state describe reports, else
/// whose selected batch fell back from the resident rust-analyzer server (#1840), in #22 order.
/// `[]` when there is none.
fn semantic_status<'a>(tiers: &Tiers, languages: impl IntoIterator<Item = &'a str>) -> Value {
    use crate::model::SemanticStatus;
    let languages: std::collections::BTreeSet<&str> = languages.into_iter().collect();
    let state = |tier: &crate::store::LanguageTier| {
        let pending = tier.pending.as_ref().and_then(|pending| {
            let state = match pending.status {
                SemanticStatus::NeedsReimport => "needsReimport",
                SemanticStatus::CatchingUp => "catchingUp",
                SemanticStatus::OlderBasis => return None,
            };
            Some((state, pending.reason.clone()))
        });
        pending.or_else(|| Some(("residentFallback", tier.resident_fallback?.reason())))
    };
    Value::Array(
        LANGUAGES
            .into_iter()
            .zip(tiers)
            .filter(|(language, _)| languages.contains(language))
            .filter_map(|(language, tier)| {
                let (state, reason) = state(tier)?;
                Some(json!({"language":language,"state":state,"reason":reason}))
            })
            .collect(),
    )
}

pub fn describe(
    id: &Value,
    label: &str,
    state: &str,
    progress: Option<Value>,
    counts: Option<LanguageCounts>,
    basis: Option<Value>,
    degraded: bool,
) -> Value {
    let partial = counts.as_ref().is_none_or(|(rows, tiers)| {
        rows.iter()
            .chain(tiers.iter().map(|tier| &tier.counts))
            .any(|row| row[2] != 0 || row[3] != 0)
            || tiers.iter().any(|tier| {
                tier.documents
                    .iter()
                    .any(|status| status.projection.semantic_status.is_pending())
            })
    });
    let languages: Vec<Value> = counts.as_ref().map_or_else(Vec::new, |(rows, tiers)| {
        describe_language_status(rows, tiers)
    });
    let deadline_ms = u64::try_from(super::CALL_DEADLINE.as_millis()).unwrap_or(u64::MAX);
    json!({"schemaVersion":1,"requestId":id,"evidenceBasis":basis,
      "data":{"workspaceLabel":label,"indexState":state,"progress":progress,
      "watcherDegraded":degraded,"languages":languages,"toolVersion":super::catalog::TOOL_VERSION,"schemaVersion":1,
      "searchIndex":crate::search_model::SearchAvailability::default(),
      // #851: the head's apps, when its architecture is read; the call fills them in.
      "apps":{"state":"unavailable","items":[],"noApp":null},
      "limits":{"requestBytes":16384,"responseBytes":65536,"sourceBytes":crate::store::mcp_read::SOURCE_BYTES,
        "sourceLines":crate::store::mcp_read::SOURCE_LINES,"defaultLimit":20,"callDefaultLimit":super::CALL_DEFAULT_LIMIT,
        "maxLimit":50,"pageBytes":super::architecture::PAGE_BYTES,"calleeTextBytes":CALLEE_TEXT_BYTES,
        "hintWorkMs":1000,"deadlineMs":deadline_ms,"concurrency":super::admission::MAX_ACTIVE}},
      "warnings":[],"partial":partial,"truncated":false,"truncationReason":null})
}

/// Explore's workspace inventory, over describe's projection and one passive app
/// sample. The mandatory prefix is separate from the pageable app/no-app population.
pub fn workspace_inventory(
    data: &Value,
    apps: &Value,
    configuration: &Option<Value>,
) -> (Vec<Value>, Vec<Value>, Value) {
    let tagged = |tag, row| json!({"type":tag,"row":row});
    let mut fixed = vec![tagged(
        "workspace_status",
        json!({
        "indexState":data["indexState"],"progress":data["progress"],
        "watcherDegraded":data["watcherDegraded"],"toolVersion":data["toolVersion"],
        "searchIndex":data["searchIndex"]}),
    )];
    fixed.extend(
        data["languages"]
            .as_array()
            .into_iter()
            .flatten()
            .cloned()
            .map(|language| tagged("language", language)),
    );
    let mut items = Vec::new();
    if apps["state"] == "ready" {
        for (ordinal, app) in apps["items"].as_array().into_iter().flatten().enumerate() {
            items.push(tagged(
                "app",
                json!({
                    "identity":{"ordinal":ordinal,"configuration":configuration},"app":app
                }),
            ));
        }
        if !apps["noApp"].is_null() {
            items.push(tagged(
                "no_app",
                json!({"fileCount":apps["noApp"]["fileCount"]}),
            ));
        }
    }
    let meta = json!({"workspaceLabel":data["workspaceLabel"],"limits":data["limits"],
        "apps":{"state":apps["state"]}});
    (fixed, items, meta)
}

/// Describe's page of failed and partial semantic documents (#780): from the sorted
/// `documents`, the items at `offset`, at most the request's `limit` (default 20), such
/// that the complete JSON-RPC response line (envelope, summary, `workspace`, `catchingUp`,
/// `searchIndex` and LF) stays inside the architecture page target; a page always holds
/// its first document. Run on the final envelope, once every other field is attached.
/// `page` continues it as architecture paging does; an offset past the end fails
/// `range_too_large` with the admitted basis.
pub fn coverage_documents(
    id: &Value,
    mut envelope: Value,
    documents: Vec<crate::store::CoverageDocument>,
    request: &Value,
    modern: bool,
) -> Value {
    let uint = |field: &str| request.get(field).and_then(super::wire::uint);
    let offset = uint("offset").unwrap_or(0);
    let limit = uint("limit").map_or(COVERAGE_DOCUMENTS_DEFAULT, |limit| limit as usize);
    let total = documents.len() as u64;
    if offset > total {
        let mut failure = super::tools::failure(id, "range_too_large");
        failure["error"]["currentBasis"] = envelope["evidenceBasis"].clone();
        for field in ["workspace", "catchingUp"] {
            if let Some(value) = envelope.get(field) {
                failure[field] = value.clone();
            }
        }
        return failure;
    }
    let items: Vec<Value> = documents
        .into_iter()
        .skip(offset as usize)
        .take(limit)
        .map(|document| {
            json!({"language":document.language,"path":document.path,
                "state":if document.failed { "failed" } else { "partial" },
                "reasons":document.reasons})
        })
        .collect();
    let page = |shown: usize| {
        let mut envelope = envelope.clone();
        let next = offset + shown as u64;
        envelope["data"]["coverageDocuments"] = json!({"items":items[..shown],
            "page":{"offset":offset,"nextOffset":(next < total).then_some(next),"total":total}});
        envelope
    };
    // Each added document grows the line by far more than a shorter `nextOffset` saves.
    let fits =
        |shown: usize| line_bytes(id, &page(shown), modern) <= super::architecture::PAGE_BYTES;
    let mut shown = items.len().min(1);
    while shown < items.len() && fits(shown + 1) {
        shown += 1;
    }
    envelope = page(shown);
    envelope
}

/// The bytes of describe's complete JSON-RPC response line for `envelope`, LF included.
pub fn line_bytes(id: &Value, envelope: &Value, modern: bool) -> usize {
    line_bytes_of("trellis_workspace_describe", id, envelope, modern)
}

/// [`line_bytes`] of the tool `name`, whose text summary the line holds.
fn line_bytes_of(name: &str, id: &Value, envelope: &Value, modern: bool) -> usize {
    let result = super::tools::result(name, envelope.clone(), modern);
    serde_json::to_vec(&json!({"jsonrpc":"2.0","id":id,"result":result}))
        .map_or(usize::MAX, |line| line.len() + 1)
}

/// Documents on one describe coverage page without a `limit` (#780).
pub const COVERAGE_DOCUMENTS_DEFAULT: usize = 20;

#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;

/// The measured record and closure fit together or fail; only the optional body can shrink.
pub fn declaration(
    id: &Value,
    result: crate::store::mcp_read::McpDeclarationWithLines,
    tiers: &Tiers,
    root: &std::path::Path,
    catching_up: bool,
    modern: bool,
) -> Option<Value> {
    let (documents, refs) = document_table([&result.source.document]).ok()?;
    let doc = document_ref(&refs, &result.source.document)?;
    let mut data = declaration_value(&result, doc)?;
    let crate::store::mcp_read::McpDeclarationWithLines {
        selected: result,
        body,
        ..
    } = result;
    data["documents"] = json!(documents);
    data["coverage"] = json!(result.coverage);
    data["provenance"] = json!(result.provenance);
    let syntax: Vec<&str> = result
        .coverage
        .iter()
        .filter(|c| record_incomplete(c))
        .map(|c| c.language.as_str())
        .collect();
    let incomplete = !syntax.is_empty();
    let mut warnings: Vec<Value> = coverage_incomplete(&syntax, &[]).into_iter().collect();
    warnings.extend(syntax_only(
        tiers,
        [result.declaration.document.language.as_str()],
    ));
    let basis = json!({"indexGeneration":result.pin.index_generation.to_string(),
        "indexRevision":result.pin.index_revision});
    let mut envelope = json!({"schemaVersion":1,"requestId":id,"workspace":root,"catchingUp":catching_up,
        "evidenceBasis":basis,"data":data,
        "warnings":warnings,"partial":incomplete,"truncated":false,"truncationReason":null,
        "semanticStatus":semantic_status(tiers, [result.declaration.document.language.as_str()])});
    let fits = |envelope: &Value| {
        let frame = json!({"jsonrpc":"2.0","id":id,
             "result":super::tools::result("trellis_declaration", envelope.clone(), modern)});
        serde_json::to_vec(&frame).is_ok_and(|bytes| bytes.len() < super::wire::RESPONSE_BYTES)
    };
    if let Some(body) = body {
        let write_body = |envelope: &mut Value, text: &str, omitted: u64| {
            envelope["data"]["body"] =
                json!({"text":text,"truncated":omitted > 0,"omittedLines":omitted});
            fits(envelope)
        };
        if !write_body(&mut envelope, &body.text, body.omitted_lines) {
            // Escape expansion or accompanying evidence can exhaust the frame before the
            // raw source limits. Count the additional omissions at whole LF boundaries.
            let ends: Vec<usize> = std::iter::once(0)
                .chain(body.text.split_inclusive('\n').scan(0, |end, line| {
                    *end += line.len();
                    Some(*end)
                }))
                .collect();
            let omitted = |shown: usize| body.omitted_lines + (ends.len() - 1 - shown) as u64;
            let mut low = 0;
            let mut high = ends.len() - 1;
            while low + 1 < high {
                let shown = (low + high) / 2;
                if write_body(&mut envelope, &body.text[..ends[shown]], omitted(shown)) {
                    low = shown;
                } else {
                    high = shown;
                }
            }
            if !write_body(&mut envelope, &body.text[..ends[low]], omitted(low)) {
                return None;
            }
        }
        Some(envelope)
    } else {
        fits(&envelope).then_some(envelope)
    }
}

fn declaration_value(
    result: &crate::store::mcp_read::McpDeclarationWithLines,
    doc: usize,
) -> Option<Value> {
    let source = &result.source;
    let result = &result.selected;
    let mut compact = serde_json::to_value(&result.declaration).ok()?;
    let fields = compact.as_object_mut()?;
    for field in ["document", "revisionId", "provenanceId"] {
        fields.remove(field);
    }
    Some(json!({"stableLookupKey":source.stable_lookup_key,
        "displayKey":crate::references::display_key(&result.declaration),
        "declaration":compact,"doc":doc,
        "lines":source.lines.map(|lines| json!({"start":lines.start,"end":lines.end})),
        "evidence":{"evidenceTier":"syntax","semanticBasis":null,"freshness":"fresh","staleBecause":[]}}))
}

/// Budget the actual structured-plus-summary JSON-RPC frame, including LF. `unmeasured`
/// holds the searched documents whose unmeasured source could hold a matching name (#1674).
#[allow(clippy::too_many_arguments)]
pub fn find(
    id: &Value,
    result: crate::store::mcp_read::McpFindWithLines,
    unmeasured: &crate::store::unmeasured::Unmeasured,
    tiers: &Tiers,
    root: &std::path::Path,
    catching_up: bool,
    modern: bool,
    compact: bool,
) -> Result<Option<Value>, &'static str> {
    symbols(
        id,
        result,
        tiers,
        root,
        catching_up,
        modern,
        SymbolMode::Find(unmeasured),
        compact,
    )
}

/// Exact resolution never emits a candidate prefix or uses the ordinary find limit.
pub fn find_lookup(
    id: &Value,
    result: crate::store::mcp_read::McpFindWithLines,
    tiers: &Tiers,
    root: &std::path::Path,
    catching_up: bool,
    modern: bool,
    compact: bool,
) -> Result<Option<Value>, &'static str> {
    symbols(
        id,
        result,
        tiers,
        root,
        catching_up,
        modern,
        SymbolMode::ExactFind,
        compact,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn lookup_candidates(
    id: &Value,
    name: &str,
    key: &str,
    result: crate::store::mcp_read::McpFindWithLines,
    tiers: &Tiers,
    root: &std::path::Path,
    catching_up: bool,
    modern: bool,
) -> Result<Option<Value>, &'static str> {
    symbols(
        id,
        result,
        tiers,
        root,
        catching_up,
        modern,
        SymbolMode::Candidates(name, key),
        false,
    )
}

#[derive(Clone, Copy)]
enum SymbolMode<'a> {
    Find(&'a crate::store::unmeasured::Unmeasured),
    ExactFind,
    Candidates(&'a str, &'a str),
    Search(&'a [Vec<String>], &'a Value, crate::search_rank::SearchRole),
}

/// Search relevance decorates syntax evidence; it never changes native completeness.
pub fn search(
    id: &Value,
    result: super::search::SearchResult,
    tiers: &Tiers,
    root: &std::path::Path,
    catching_up: bool,
    modern: bool,
    compact: bool,
) -> Result<Option<Value>, &'static str> {
    let _phase = crate::search_model::SearchPhaseTimer::start("search_projection");
    if result.matched_by.len() != result.symbols.symbols.len()
        || result.matched_by.iter().any(|arms| {
            !matches!(
                arms.iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>()
                    .as_slice(),
                ["lexical"] | ["vector"] | ["lexical", "vector"]
            )
        })
    {
        return Err("store_unavailable: invalid search arm membership");
    }
    let status = serde_json::to_value(result.search_index)
        .map_err(|_| "store_unavailable: search status serialization")?;
    symbols(
        id,
        result.symbols,
        tiers,
        root,
        catching_up,
        modern,
        SymbolMode::Search(&result.matched_by, &status, result.role),
        compact,
    )
}

/// #715: each distinct coverage diagnostic once, in first-row order, with each row's
/// `diagnostic` replaced by `diagnosticRef` (null without one). Re-inlining the table gives
/// back the native coverage rows.
fn coverage_diagnostics(
    rows: &[&crate::native_evidence::Coverage],
) -> Result<(Vec<Value>, Vec<String>), &'static str> {
    let mut diagnostics: Vec<String> = Vec::new();
    let rows = rows
        .iter()
        .map(|row| {
            let mut value =
                serde_json::to_value(row).map_err(|_| "store_unavailable: coverage projection")?;
            let fields = value
                .as_object_mut()
                .ok_or("store_unavailable: coverage projection")?;
            fields.remove("diagnostic");
            let reference = row.diagnostic.as_ref().map(|diagnostic| {
                diagnostics
                    .iter()
                    .position(|seen| seen == diagnostic)
                    .unwrap_or_else(|| {
                        diagnostics.push(diagnostic.clone());
                        diagnostics.len() - 1
                    })
            });
            fields.insert("diagnosticRef".into(), json!(reference));
            Ok(value)
        })
        .collect::<Result<_, &'static str>>()?;
    Ok((rows, diagnostics))
}

/// Budget the actual structured-plus-summary JSON-RPC frame, not the structured envelope alone.
#[allow(clippy::too_many_arguments)]
fn symbols(
    id: &Value,
    result: crate::store::mcp_read::McpFindWithLines,
    tiers: &Tiers,
    root: &std::path::Path,
    catching_up: bool,
    modern: bool,
    mode: SymbolMode<'_>,
    compact: bool,
) -> Result<Option<Value>, &'static str> {
    let search = match mode {
        SymbolMode::Search(matched_by, status, role) => Some((matched_by, status, role)),
        _ => None,
    };
    let atomic = matches!(mode, SymbolMode::ExactFind | SymbolMode::Candidates(..));
    if atomic && result.has_more {
        return Err("store_unavailable: incomplete lookup resolution");
    }
    // #156: completeness is a property of the whole searched scope, carried by
    // `scopeCoverage`; per-document coverage covers only the emitted symbols. #1674: find
    // scopes it to the documents whose unmeasured source could hold a matching name; exact
    // lookups, lookup alternatives and search keep the whole scope's coverage.
    let scoped = match mode {
        SymbolMode::Find(unmeasured) => Some(unmeasured),
        _ => None,
    };
    let syntax = if scoped.is_some() {
        Vec::new()
    } else {
        scope_incomplete(&result.scope)
    };
    let scoped_warning = scoped.and_then(|unmeasured| {
        completeness::unmeasured_warning(unmeasured, "a declaration matching the query")
    });
    let incomplete = !syntax.is_empty() || scoped_warning.is_some();
    // #528: `syntaxOnly` names the emitted symbols' languages without fresh selected
    // semantic evidence; with no symbols, the searched languages that have selected tuples.
    let scope_languages: Vec<&str> = LANGUAGES
        .into_iter()
        .zip(&result.scope)
        .filter(|(_, row)| row[0] != 0)
        .map(|(language, _)| language)
        .collect();
    let languages_for = |n: usize| -> Vec<&str> {
        if n == 0 {
            scope_languages.clone()
        } else {
            result.symbols[..n]
                .iter()
                .map(|symbol| symbol.symbol.declaration.document.language.as_str())
                .collect()
        }
    };
    let warnings_for = |n: usize| -> Vec<Value> {
        let mut warnings: Vec<Value> = coverage_incomplete(&syntax, &[])
            .into_iter()
            .chain(scoped_warning.clone())
            .collect();
        warnings.extend(syntax_only(tiers, languages_for(n)));
        warnings
    };
    // #715: lookup alternatives for the other tools keep the contract shape; find and
    // search trim the scope rows, share coverage diagnostics and take `compact`.
    let alternatives = matches!(mode, SymbolMode::Candidates(..));
    let compact = compact && !alternatives;
    let scope = language_status(&result.scope, tiers);
    let basis = json!({"indexGeneration":result.pin.index_generation.to_string(),
        "indexRevision":result.pin.index_revision});
    let mut last = None;
    // The empty prefix carries only the fixed envelope and the scope rows; if
    // neither it nor any hit prefix fits, the answer is range_too_large.
    // #715: the empty prefix lists every searched language while a hit prefix
    // lists only its own, so the empty frame is no lower bound on a hit frame:
    // it may overflow where one hit fits. From one hit on, each longer prefix
    // adds items and never drops a scope row, so its frame only grows.
    let start = if atomic { result.symbols.len() } else { 0 };
    for n in start..=result.symbols.len() {
        let (documents, refs) = document_table(
            result.symbols[..n]
                .iter()
                .map(|symbol| &symbol.source.document),
        )?;
        let mut symbols: Vec<Value> = result.symbols[..n].iter().map(|symbol| {
            let d = &symbol.symbol.declaration;
            let lines = symbol.source.lines.map(|lines| json!({"start":lines.start,"end":lines.end}));
            let doc = document_ref(&refs, &symbol.source.document).ok_or("store_unavailable: missing document ref")?;
            // #715 compact: the follow-up handles only; the path replaces the document ref.
            Ok(if compact {
                json!({"symbolId":d.syntax_id,"name":d.name,"stableLookupKey":symbol.source.stable_lookup_key,
                    "kind":d.kind,"role":d.role,"path":d.document.path,"lines":lines,"evidenceTier":"syntax"})
            } else {
                json!({"symbolId":d.syntax_id,"name":d.name,"displayKey":crate::references::display_key(d),"stableLookupKey":symbol.source.stable_lookup_key,
                    "kind":d.kind,"role":d.role,"doc":doc,"range":d.range,"nameRange":d.name_range,"lines":lines,
                    "evidenceTier":"syntax","semanticBasis":null,"freshness":"fresh","staleBecause":[]})
            })
        }).collect::<Result<Vec<_>, &'static str>>()?;
        if let Some((matched_by, _, _)) = search {
            for (index, symbol) in symbols.iter_mut().enumerate() {
                symbol["rank"] = json!(index + 1);
                symbol["matchedBy"] = json!(matched_by[index]);
            }
        }
        let emitted = &result.symbols[..n];
        let mut closure: Vec<&crate::native_evidence::Provenance> = Vec::new();
        for symbol in emitted {
            let id = &symbol.symbol.declaration.provenance_id;
            if !closure.iter().any(|p| *p.id == **id) {
                closure.push(
                    result
                        .provenance
                        .iter()
                        .find(|p| *p.id == **id)
                        .ok_or("store_unavailable: missing proof")?,
                );
            }
        }
        closure.sort_by(|a, b| a.id.cmp(&b.id));
        let mut coverage: Vec<&crate::native_evidence::Coverage> = Vec::new();
        for symbol in emitted {
            let c = &symbol.symbol.coverage;
            if !coverage.iter().any(|seen| {
                (
                    &seen.producer_id,
                    &seen.language,
                    &seen.source_set_id,
                    &seen.document_path,
                    &seen.revision_id,
                ) == (
                    &c.producer_id,
                    &c.language,
                    &c.source_set_id,
                    &c.document_path,
                    &c.revision_id,
                )
            }) {
                coverage.push(c);
            }
        }
        coverage.sort_by(|a, b| {
            (
                &a.producer_id,
                language_rank(&a.language),
                &a.source_set_id,
                &a.document_path,
                &a.revision_id,
            )
                .cmp(&(
                    &b.producer_id,
                    language_rank(&b.language),
                    &b.source_set_id,
                    &b.document_path,
                    &b.revision_id,
                ))
        });
        let truncated = n < result.symbols.len() || result.has_more;
        let data = if alternatives {
            json!({"symbols":symbols,"documents":documents,"coverage":coverage,"scopeCoverage":scope,"provenance":closure})
        } else {
            // #715: only the scope rows of the emitted items' languages (with none, the
            // searched languages), in #22 order. Completeness still covers every row.
            let languages = languages_for(n);
            let scope: Vec<&Value> = LANGUAGES
                .iter()
                .zip(&scope)
                .filter(|(language, _)| languages.contains(language))
                .map(|(_, row)| row)
                .collect();
            if compact {
                json!({"symbols":symbols,"scopeCoverage":scope})
            } else {
                let (coverage, diagnostics) = coverage_diagnostics(&coverage)?;
                json!({"symbols":symbols,"documents":documents,"coverage":coverage,
                    "coverageDiagnostics":diagnostics,"scopeCoverage":scope,"provenance":closure})
            }
        };
        let mut envelope = json!({"schemaVersion":1,"requestId":id,"workspace":root,
            "catchingUp":catching_up,"evidenceBasis":basis,"data":data,
            "warnings":warnings_for(n),"partial":incomplete || truncated,"truncated":truncated,
            "truncationReason": if n < result.symbols.len() {Some("response_bytes")}
                else if result.has_more {Some("limit")} else {None}});
        let name = if let Some((_, status, role)) = search {
            let data = envelope["data"].as_object_mut().expect("symbol data");
            let hits = data.remove("symbols").expect("symbol list");
            data.insert("hits".into(), hits);
            data.insert("searchIndex".into(), status.clone());
            data.insert("role".into(), json!(role));
            "trellis_search_symbols"
        } else if let SymbolMode::Candidates(name, key) = mode {
            let data = envelope["data"].as_object_mut().expect("symbol data");
            let candidates = data.remove("symbols").expect("symbol list");
            data.insert("candidates".into(), candidates);
            data.insert("lookupKey".into(), json!(key));
            name
        } else {
            "trellis_find_symbols"
        };
        let response = super::tools::result(name, envelope.clone(), modern);
        let frame = json!({"jsonrpc":"2.0","id":id,"result":response});
        if serde_json::to_vec(&frame)
            .map_err(|_| "store_unavailable: serialization")?
            .len()
            < super::wire::RESPONSE_BYTES
        {
            last = Some(envelope);
        } else if n > 0 {
            break;
        }
    }
    Ok(last)
}

pub(super) mod targets;

#[cfg(test)]
mod find_tests;

#[cfg(test)]
mod search_tests;

#[cfg(test)]
mod compact_symbol_tests;

/// One call item's binding and evidence fields (#467). Without a selected binding they are
/// the syntax-only constants: no binding, unresolved, missing evidence, fresh syntax.
struct CallEvidence {
    binding: Value,
    disposition: &'static str,
    target_id: Value,
    boundary_reason: Value,
    evidence_tier: &'static str,
    semantic_basis: Value,
    freshness: Value,
    historical_freshness: Value,
    projection: Value,
}

fn call_evidence(
    semantic: Option<&crate::store::CallSemantic>,
    projection: Option<&crate::model::SemanticProjection>,
) -> Result<CallEvidence, &'static str> {
    use crate::graph_query::BoundaryReason;
    use crate::semantic_evidence::Resolution;
    let Some(semantic) = semantic else {
        return Ok(CallEvidence {
            binding: Value::Null,
            disposition: "unresolved",
            target_id: Value::Null,
            boundary_reason: json!("missingEvidence"),
            evidence_tier: "syntax",
            semantic_basis: Value::Null,
            freshness: if projection.is_some() {
                json!("possiblyStale")
            } else {
                json!("fresh")
            },
            historical_freshness: Value::Null,
            projection: json!(projection),
        });
    };
    let value = |v: serde_json::Result<Value>| {
        v.map_err(|_| "store_unavailable: semantic binding projection")
    };
    Ok(CallEvidence {
        binding: value(serde_json::to_value(&semantic.binding))?,
        disposition: match semantic.boundary_reason {
            BoundaryReason::Stale => "staleTarget",
            _ => match semantic.binding.resolution {
                Resolution::Resolved => "resolved",
                Resolution::External => "external",
                Resolution::Ambiguous => "ambiguous",
                Resolution::Unresolved => "unresolved",
            },
        },
        target_id: json!(semantic.target_id),
        boundary_reason: value(serde_json::to_value(semantic.boundary_reason))?,
        evidence_tier: "semantic",
        semantic_basis: value(serde_json::to_value(&semantic.provenance.basis))?,
        freshness: value(serde_json::to_value(semantic.effective_freshness))?,
        historical_freshness: value(serde_json::to_value(semantic.historical_freshness))?,
        projection: value(serde_json::to_value(&semantic.projection))?,
    })
}

fn call_projection<'a>(
    semantic: &'a crate::store::McpSemantic,
    document: &crate::native_evidence::DocumentKey,
) -> Option<&'a crate::model::SemanticProjection> {
    semantic
        .documents
        .iter()
        .find(|status| status.language == document.language && status.path == document.path)
        .map(|status| &status.projection)
}

/// A semantic coverage or provenance row in the wire's shared `Coverage`/`Provenance` shape.
fn wire_row<T: serde::Serialize, U: serde::de::DeserializeOwned>(
    row: &T,
) -> Result<U, &'static str> {
    serde_json::to_value(row)
        .and_then(serde_json::from_value)
        .map_err(|_| "store_unavailable: semantic evidence projection")
}

/// #528: emit each distinct semantic basis once per response. Items carry
/// `semanticBasisRef` and proofs `basisRef`, both indexes into `semanticBases`, instead of
/// repeating the whole basis. Equal bases share one entry; refs follow the entries'
/// canonical serialization, so equal answers serialize byte-identically.
fn intern_bases<P: serde::Serialize>(
    items: &mut [Value],
    provenance: impl IntoIterator<Item = P>,
) -> Result<(Vec<Value>, Vec<Value>), &'static str> {
    use std::collections::BTreeMap;
    let provenance: Vec<Value> = provenance
        .into_iter()
        .map(|row| {
            serde_json::to_value(row).map_err(|_| "store_unavailable: provenance projection")
        })
        .collect::<Result<_, _>>()?;
    let key = |basis: &Value| {
        serde_json::to_string(basis).map_err(|_| "store_unavailable: basis projection")
    };
    let mut unique: BTreeMap<String, Value> = BTreeMap::new();
    for basis in items
        .iter()
        .map(|item| &item["semanticBasis"])
        .chain(provenance.iter().map(|row| &row["basis"]))
        .filter(|basis| !basis.is_null())
    {
        unique.insert(key(basis)?, basis.clone());
    }
    let refs: BTreeMap<&str, usize> = unique
        .keys()
        .enumerate()
        .map(|(index, key)| (key.as_str(), index))
        .collect();
    let reference = |basis: &Value| -> Result<Value, &'static str> {
        if basis.is_null() {
            return Ok(Value::Null);
        }
        Ok(json!(refs[key(basis)?.as_str()]))
    };
    for item in items.iter_mut() {
        let item = item
            .as_object_mut()
            .ok_or("store_unavailable: item projection")?;
        let basis = item.remove("semanticBasis").unwrap_or(Value::Null);
        item.insert("semanticBasisRef".into(), reference(&basis)?);
    }
    let provenance = provenance
        .into_iter()
        .map(|mut row| {
            let fields = row
                .as_object_mut()
                .ok_or("store_unavailable: provenance projection")?;
            let basis = fields.remove("basis").unwrap_or(Value::Null);
            fields.insert("basisRef".into(), reference(&basis)?);
            Ok(row)
        })
        .collect::<Result<Vec<_>, &'static str>>()?;
    let table = unique
        .values()
        .enumerate()
        .map(|(index, basis)| {
            let mut entry = basis.clone();
            entry["ref"] = json!(index);
            entry
        })
        .collect();
    Ok((table, provenance))
}

/// Keep each historical proof labelled even when detached from its call item.
fn label_projected_proofs(
    provenance: &mut [Value],
    semantic: &crate::store::McpSemantic,
    count: usize,
) -> Result<(), &'static str> {
    let mut labels = std::collections::BTreeMap::new();
    for call in (0..count).filter_map(|index| semantic.call(index)) {
        let Some(projection) = &call.projection else {
            continue;
        };
        for proof in &call.proofs {
            let label = json!({"projection":projection,"historicalFreshness":proof.freshness,
                "effectiveFreshness":projection.effective_freshness(proof.freshness)});
            if let Some(previous) = labels.insert(proof.id.as_str(), label.clone())
                && previous != label
            {
                return Err("store_unavailable: conflicting projected proof");
            }
        }
    }
    for proof in provenance {
        if let Some(label) = proof["id"].as_str().and_then(|id| labels.get(id)) {
            let fields = label
                .as_object()
                .ok_or("store_unavailable: projected proof label")?;
            proof
                .as_object_mut()
                .ok_or("store_unavailable: projected proof")?
                .extend(fields.clone());
        }
    }
    Ok(())
}

/// #528 compact mode: keep the answer (items, refs, dispositions, targets, warnings and
/// completeness) and drop the proof detail: `coverage`, `provenance`, `semanticBases`,
/// and each item's `binding` and `semanticBasisRef`. Projection and historical freshness
/// stay on each item; `semanticDocuments` keeps pending selections without bindings.
fn compact_data(data: &mut Value, items: &str) {
    if let Some(fields) = data.as_object_mut() {
        for field in ["coverage", "provenance", "semanticBases"] {
            fields.remove(field);
        }
    }
    for item in data[items].as_array_mut().into_iter().flatten() {
        if let Some(item) = item.as_object_mut() {
            item.remove("binding");
            item.remove("semanticBasisRef");
        }
    }
}

/// #1690: a standalone page's place in its relation's one ordered stream: the native calls
/// (unless `segment:"producer"`), then the producer calls, then the producer references.
#[derive(Clone, Copy)]
pub struct Stream<'a> {
    /// The stream starts with the native segment (`segment:"all"`).
    pub native: bool,
    /// The producer segments as read for this page, calls before references: their totals and
    /// their window's rows.
    pub references: &'a crate::store::mcp_read::McpReferenceRelation,
    /// How many of the window's rows the page lists, a prefix of them.
    pub emitted: usize,
}

impl Stream<'_> {
    fn read(&self) -> usize {
        self.references.groups.first().map_or(0, Vec::len)
    }

    fn total(&self) -> usize {
        self.references.totals.first().copied().unwrap_or(0)
    }
}

/// #1700: how a call-list projection relates to its whole relation.
#[derive(Clone, Copy)]
pub enum Paging<'a> {
    /// An Explore section's page: its cursor and its whole relation's site counts.
    Section(completeness::Section),
    /// A standalone tool's page, from the relation's `offset`th call; for compact incoming
    /// rows the callers' stable keys by syntax ID; and the request's arguments, which a cut
    /// page's `nextCall` repeats. #1690: with `stream`, `offset` counts the rows of the whole
    /// stream, native calls and then producer references.
    Standalone {
        offset: usize,
        caller_keys: Option<&'a std::collections::BTreeMap<String, String>>,
        arguments: Option<&'a serde_json::Map<String, Value>>,
        stream: Option<Stream<'a>>,
    },
}

/// The most calls one standalone page lists: the `limit` maximum.
const CALL_MAX_LIMIT: usize = 50;

impl Paging<'_> {
    /// A standalone first page without its request's arguments.
    pub(super) const FIRST: Self = Self::Standalone {
        offset: 0,
        caller_keys: None,
        arguments: None,
        stream: None,
    };

    /// The same page listing `emitted` producer rows, calls and then references (#1690).
    fn emitting(self, emitted: usize) -> Self {
        match self {
            Self::Standalone {
                offset,
                caller_keys,
                arguments,
                stream,
            } => Self::Standalone {
                offset,
                caller_keys,
                arguments,
                stream: stream.map(|stream| Stream { emitted, ..stream }),
            },
            section => section,
        }
    }

    /// A standalone page's `data.page`: its offset, the offset that continues it (null on the
    /// last page), and then the ready-to-send continuation of `tool`, pinned to the answer's
    /// basis so that a final page read at it can count the whole relation (#1700).
    fn page(self, tool: &str, next: Option<usize>, pin: crate::model::IndexPin) -> Option<Value> {
        let Self::Standalone {
            offset, arguments, ..
        } = self
        else {
            return None;
        };
        let mut page = json!({"offset":offset,"nextOffset":next});
        if let (Some(next), Some(arguments)) = (next, arguments) {
            let mut arguments = arguments.clone();
            arguments.insert("offset".to_owned(), json!(next));
            arguments.insert(
                "expectedBasis".to_owned(),
                json!({"indexGeneration":pin.index_generation.to_string(),
                    "indexRevision":pin.index_revision}),
            );
            // A ready-to-send hint must be sendable: it is given only when its request frame
            // fits the request cap (#1700 review). Otherwise `nextOffset` alone continues it,
            // with the shorter `symbolId` in place of a long `lookupKey`.
            if next_call_fits(tool, &arguments) {
                page["nextCall"] = json!({"tool":tool,"arguments":arguments});
            }
        }
        Some(page)
    }

    /// The site counts an answer reports, and the offset the counts start from: a section's,
    /// already counted for its page (#1783); a standalone page's own sites; or, on the last
    /// page of a relation read at an `expectedBasis`, the whole relation's, with the sites
    /// `before` it (#1700).
    fn sites(
        self,
        page: (u64, u64),
        before: Option<(u64, u64)>,
        next: Option<usize>,
    ) -> (u64, u64, usize) {
        match self {
            Self::Section(section) => (
                section.sites.0,
                section.sites.1,
                section.page.counted_from(),
            ),
            Self::Standalone { offset, .. } => match before {
                Some((bound, unproven)) if next.is_none() => (bound + page.0, unproven + page.1, 0),
                _ => (page.0, page.1, offset),
            },
        }
    }

    /// The offset the page starts at.
    fn offset(self) -> usize {
        match self {
            Self::Section(section) => section.page.offset,
            Self::Standalone { offset, .. } => offset,
        }
    }

    /// The relation's producer calls, on this page or not (#1690).
    fn producer_calls(self) -> u64 {
        match self {
            Self::Section(section) => section.producer_calls,
            Self::Standalone { stream, .. } => {
                stream.map_or(0, |stream| segment_totals(stream.references).0 as u64)
            }
        }
    }

    /// Whether this page lists the native segment: not a `segment:"producer"` page (#1690).
    fn native(self) -> bool {
        match self {
            Self::Standalone {
                stream: Some(stream),
                ..
            } => stream.native,
            _ => true,
        }
    }

    /// What cut the page short of the rest of its stream, the response bytes or `limit`, and
    /// whether a larger `limit` would also hold more. The page lists `count` of the `listed`
    /// native calls read for it, and `has_more` says more native calls follow (#1700). #1690:
    /// then its producer references, a prefix of those read for it.
    fn cut(self, count: usize, listed: usize, has_more: bool) -> (Option<&'static str>, bool) {
        let (count, listed, has_more) = if self.native() {
            (count, listed, has_more)
        } else {
            (0, 0, false)
        };
        if count < listed {
            return (Some("response_bytes"), false);
        }
        if has_more {
            return (Some("limit"), listed < CALL_MAX_LIMIT);
        }
        if let Self::Standalone {
            stream: Some(stream),
            ..
        } = self
        {
            if stream.emitted < stream.read() {
                return (Some("response_bytes"), false);
            }
            if stream.references.offset + stream.emitted < stream.total() {
                return (Some("limit"), listed + stream.read() < CALL_MAX_LIMIT);
            }
        }
        (None, false)
    }

    /// The offset that continues a cut call list, and whether a larger `limit` would also
    /// hold more (#1700): a section's own cursor, or the stream position after this page.
    fn next(self, count: usize, listed: usize, has_more: bool) -> (Option<usize>, bool) {
        match self {
            Self::Section(section) => (section.page.next, false),
            Self::Standalone { offset, stream, .. } => {
                let (cut, raise_limit) = self.cut(count, listed, has_more);
                let native = if self.native() { count } else { 0 };
                let emitted = native + stream.map_or(0, |stream| stream.emitted);
                (cut.map(|_| offset + emitted), raise_limit)
            }
        }
    }

    /// #1690: the page's producer rows: its producer calls after the native rows of `list`,
    /// its producer references, and their coverage; empty samples without a stream.
    fn references(
        self,
        mut envelope: Value,
        list: &str,
        compact: bool,
    ) -> Result<Value, &'static str> {
        let Self::Standalone {
            stream: Some(stream),
            ..
        } = self
        else {
            return Ok(empty_reference_sidecar(envelope, compact));
        };
        let mut page = ReferencePage::default();
        for reference in stream
            .references
            .groups
            .first()
            .map_or(&[][..], |rows| &rows[..stream.emitted])
        {
            page.push(reference, None)?;
        }
        let (calls, references) = segment_totals(stream.references);
        envelope["data"]["producerCalls"] = page.calls.counters(calls, compact);
        envelope["data"]["references"] = page.references.sidecar(references);
        let rows = envelope["data"][list]
            .as_array_mut()
            .ok_or("store_unavailable: call rows")?;
        let no_native_row = rows.is_empty();
        rows.extend(page.calls.items.into_iter().map(|row| {
            if compact {
                compact_producer_call(&row)
            } else {
                row
            }
        }));
        // #1690: the marker rides on the first call row, native or producer.
        if no_native_row {
            mark_first_call(&mut envelope["data"], list);
        }
        mark_candidate_calls(
            envelope["data"].get_mut("completeness"),
            &stream.references.candidate_calls,
        );
        envelope["data"]["referenceCoverage"] =
            completeness::reference_coverage(stream.references.unmeasured.documents);
        Ok(envelope)
    }

    /// The most producer references a page of `count` native calls may list: none unless
    /// the native segment ends on it (#1690).
    fn reference_room(self, count: usize, listed: usize, has_more: bool) -> usize {
        match self {
            Self::Standalone {
                stream: Some(stream),
                ..
            } if !self.native() || (count == listed && !has_more) => stream.read(),
            _ => 0,
        }
    }
}

/// #1690: the longest prefix of a page's producer references that fits the response cap,
/// after its native rows. `build` projects the page with that many references.
fn fit_references(
    name: &str,
    modern: bool,
    room: usize,
    mut build: impl FnMut(usize) -> Result<Value, &'static str>,
) -> Result<usize, &'static str> {
    let mut emitted = 0;
    while emitted < room
        && frame_fits(
            name,
            &build(emitted + 1)?,
            modern,
            super::wire::RESPONSE_BYTES,
        )
    {
        emitted += 1;
    }
    Ok(emitted)
}

/// Whether `tools/call` of `tool` with `arguments` fits the transport's request cap
/// (`wire::REQUEST_BYTES`, without its LF), measured with the longest safe integer ID and the
/// modern protocol's per-request `_meta` (#1700 review).
fn next_call_fits(tool: &str, arguments: &serde_json::Map<String, Value>) -> bool {
    let frame = json!({"jsonrpc":"2.0","id":super::wire::SAFE_INTEGER,"method":"tools/call",
        "params":{"name":tool,"arguments":arguments,
            "_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28",
                "io.modelcontextprotocol/clientCapabilities":{}}}});
    serde_json::to_vec(&frame).is_ok_and(|bytes| bytes.len() <= super::wire::REQUEST_BYTES)
}

/// #1700: a compact standalone call list's rows are Explore's compact call rows (#1672): the
/// location, the caller's key and the binding outcome, with the values the rows share once in
/// `data.defaults`. The rows carry their paths, so the documents table goes.
fn slim_calls(
    data: &mut Value,
    items: &str,
    caller_keys: Option<&std::collections::BTreeMap<String, String>>,
) -> Result<(), &'static str> {
    let documents = data
        .as_object_mut()
        .and_then(|fields| fields.remove("documents"))
        .unwrap_or(Value::Null);
    let root = data["symbolId"].clone();
    let mut rows = match data[items].take() {
        Value::Array(rows) => rows,
        _ => return Err("store_unavailable: call rows"),
    };
    let tag = if items == "callers" {
        for row in &mut rows {
            let owner = row["ownerSyntaxId"].as_str().unwrap_or_default().to_owned();
            let key = caller_keys
                .and_then(|keys| keys.get(&owner))
                .cloned()
                .unwrap_or(owner);
            if let Some(fields) = row.as_object_mut() {
                fields.remove("callerDisplayKey");
                fields.insert("callerLookupKey".to_owned(), json!(key));
            }
        }
        "incoming_call"
    } else {
        "outgoing_call"
    };
    let (rows, defaults) = super::explore::compact::call_rows(rows, tag, &documents, &root)
        .map_err(|_| "store_unavailable: compact call rows")?;
    data[items] = Value::Array(rows);
    if !defaults.is_empty() {
        data["defaults"] = Value::Object(defaults);
    }
    Ok(())
}

/// Warnings-v1 for the emitted calls (#467): coverage, stale evidence and targets, ambiguous
/// bindings and, when no producer covers them, `syntaxOnly` carrying the producer note.
/// `coverage` is the answer's scoped `coverageIncomplete` (#1674): document coverage states
/// no longer raise it, since a partial semantic tuple only leaves its calls unbound and the
/// answer's completeness counts those sites.
fn call_warnings<'a>(
    coverage: Option<Value>,
    semantic: &crate::store::McpSemantic,
    emitted: impl IntoIterator<Item = &'a crate::store::CallSemantic>,
) -> Vec<Value> {
    use crate::semantic_evidence::{Freshness, Resolution};
    use std::collections::BTreeMap;
    let mut keys: BTreeMap<(u8, Option<String>), (&str, &str)> = BTreeMap::new();
    for call in emitted {
        for proof in &call.proofs {
            match call
                .projection
                .as_ref()
                .map_or(proof.freshness, |projection| {
                    projection.effective_freshness(proof.freshness)
                }) {
                Freshness::Stale => {
                    keys.insert(
                        (1, Some(proof.id.clone())),
                        ("staleEvidence", "Returned provenance is stale."),
                    );
                }
                Freshness::PossiblyStale => {
                    keys.insert(
                        (1, None),
                        (
                            "staleEvidence",
                            "At least one returned provenance is possibly stale.",
                        ),
                    );
                }
                Freshness::Fresh => {}
            }
        }
        if call.binding.stale_target == Some(true) {
            keys.insert(
                (2, Some(call.binding.provenance_id.clone())),
                ("staleTarget", "A returned binding has a stale target."),
            );
        }
        if call.binding.resolution == Resolution::Ambiguous {
            keys.insert(
                (3, Some(call.binding.provenance_id.clone())),
                ("bindingAmbiguous", "A returned binding is ambiguous."),
            );
        }
    }
    if let Some(note) = semantic.note.as_deref() {
        keys.insert((4, None), ("syntaxOnly", note));
    }
    coverage
        .into_iter()
        .chain(keys.into_iter().map(|((_, provenance), (code, message))| {
            json!({"code":code,"message":message,"provenanceId":provenance})
        }))
        .collect()
}

/// [`outgoing_page`]'s first page.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub fn outgoing(
    id: &Value,
    result: crate::store::mcp_read::McpOutgoingWithLines,
    semantic: &crate::store::McpSemantic,
    tiers: &Tiers,
    compact: bool,
    root: &std::path::Path,
    catching_up: bool,
    modern: bool,
) -> Result<Option<Value>, &'static str> {
    outgoing_page(
        id,
        result,
        semantic,
        tiers,
        compact,
        Paging::FIRST,
        root,
        catching_up,
        modern,
    )
}

/// Calls have priority over optional hints in the complete structured-plus-summary wire budget.
/// The page starts at the relation's `offset`th call (#1700).
#[allow(clippy::too_many_arguments)]
pub fn outgoing_page(
    id: &Value,
    result: crate::store::mcp_read::McpOutgoingWithLines,
    semantic: &crate::store::McpSemantic,
    tiers: &Tiers,
    compact: bool,
    paging: Paging,
    root: &std::path::Path,
    catching_up: bool,
    modern: bool,
) -> Result<Option<Value>, &'static str> {
    let build = |count, shown: &[usize], compacted, emitted| {
        let paging = paging.emitting(emitted);
        native::outgoing_rows(
            &result,
            semantic,
            tiers,
            native::RetainedRows {
                range: 0..count,
                compact: compacted,
                local_closure: false,
                producer_calls: 0,
                paging: Some(paging),
                section: None,
            },
            shown,
        )
        .map(|projection| projection.envelope(id, result.owner.selected.pin, root, catching_up))
        .and_then(|envelope| paging.references(envelope, "calls", compacted))
    };
    let fits = |envelope: &Value, cap| {
        fits_with_reference_reservation("trellis_outgoing_calls", envelope, modern, cap)
    };
    let mut count = 0;
    let mut shown = Vec::new();
    if !fits(&build(0, &[], compact, 0)?, super::wire::RESPONSE_BYTES) {
        return Ok(None);
    }
    while count < result.calls.len() {
        shown.push(0);
        if !fits(
            &build(count + 1, &shown, compact, 0)?,
            super::wire::RESPONSE_BYTES,
        ) {
            shown.pop();
            break;
        }
        count += 1;
    }
    if count == 0 && !result.calls.is_empty() {
        return Ok(None);
    }
    // #528: optional hints fill only to the page target, not the whole cap, so a default
    // page of calls stays agent-sized; hints left out are counted in `omitted`. They are
    // chosen on the full answer whatever the mode, so compact uses the same optional
    // evidence to compute warnings and completeness for the same call prefix (#944: compact
    // does not show the hints themselves).
    'candidate: for (index, item) in result.calls[..count].iter().enumerate() {
        for _ in 0..item.selected.candidates.len().min(8) {
            shown[index] += 1;
            if !fits(
                &build(count, &shown, false, 0)?,
                super::architecture::PAGE_BYTES,
            ) {
                shown[index] -= 1;
                break 'candidate;
            }
        }
    }
    // #1690: producer references follow the native segment once it ends on this page, in
    // the bytes the native rows left; a page whose first row cannot fit is refused.
    let room = paging.reference_room(count, result.calls.len(), result.has_more);
    let emitted = fit_references("trellis_outgoing_calls", modern, room, |emitted| {
        build(count, &shown, compact, emitted)
    })?;
    if count == 0 && emitted == 0 && room > 0 {
        return Ok(None);
    }
    Ok(Some(build(count, &shown, compact, emitted)?))
}

/// #1790, #1690: a standalone call list's first call row, native or producer, carries `list`,
/// the answer's status scoped to its native calls. Producer reference rows
/// (`data.references`) carry none.
fn mark_first_call(data: &mut Value, field: &str) {
    if let Some(marker) =
        completeness::list_marker(&data["completeness"], Some(completeness::NATIVE_CALLS))
        && let Some(rows) = data[field].as_array_mut()
    {
        completeness::mark_first(rows.iter_mut(), |_| true, &marker);
    }
}

/// Uncapped shared DTO builder. The standalone fitter and retained-facts projection
/// both use this implementation; it performs no admission, IO or timing.
fn project_outgoing(
    result: &crate::store::mcp_read::McpOutgoingWithLines,
    semantic: &crate::store::McpSemantic,
    tiers: &Tiers,
    compact: bool,
    count: usize,
    shown: &[usize],
    paging: Paging,
) -> Result<native::NativeProjection, &'static str> {
    use std::collections::BTreeMap;
    let owner_display = crate::references::display_key(&result.owner.selected.declaration);
    let compacted = compact;
    // #944: compact items carry no hints, so its table lists the call documents only.
    let versions = result.calls[..count]
        .iter()
        .enumerate()
        .flat_map(|(index, item)| {
            let hinted = if compacted { 0 } else { shown[index] };
            std::iter::once(&item.source.document).chain(item.candidate_documents[..hinted].iter())
        });
    let (documents, refs) = document_table(versions)?;
    // The full answer's languages, shown hints included, in either mode.
    let languages: Vec<&str> =
        std::iter::once(result.owner.selected.declaration.document.language.as_str())
            .chain(
                result.calls[..count]
                    .iter()
                    .zip(shown)
                    .flat_map(|(item, n)| {
                        std::iter::once(&item.source.document)
                            .chain(&item.candidate_documents[..*n])
                            .map(|version| version.document.language.as_str())
                    }),
            )
            .collect();
    let semantic_status = semantic_status(tiers, languages);
    let mut coverage = BTreeMap::new();
    let mut provenance = BTreeMap::new();
    for row in &result.owner.selected.coverage {
        coverage.insert(
            (
                row.producer_id.clone(),
                row.language.clone(),
                row.source_set_id.clone(),
                row.document_path.clone(),
                row.revision_id.clone(),
            ),
            row.clone(),
        );
    }
    for row in &result.owner.selected.provenance {
        provenance.insert(row.id.clone(), row.clone());
    }
    let mut calls = Vec::new();
    // Top-level truncation describes the required calls only (#167); optional
    // hint clipping is reported per call in `nativeCandidates.omitted`.
    let limited = result.has_more;
    let mut clipped = false;
    for (index, item) in result.calls[..count].iter().enumerate() {
        let text = item.selected.callee_text.as_deref();
        clipped |= item.selected.callee_text_truncated;
        let n = shown[index];
        for (candidate, version) in item.selected.candidates[..n]
            .iter()
            .zip(&item.candidate_documents[..n])
        {
            if *candidate.declaration.document != version.document
                || *candidate.declaration.revision_id != *version.revision_id
                || *candidate.declaration.provenance_id != *version.provenance_id
                || candidate.provenance.id != version.provenance_id
                || candidate.provenance.content_hash != version.content_hash
            {
                return Err("store_unavailable: candidate proof mismatch");
            }
            let c = &candidate.coverage;
            coverage.insert(
                (
                    c.producer_id.clone(),
                    c.language.clone(),
                    c.source_set_id.clone(),
                    c.document_path.clone(),
                    c.revision_id.clone(),
                ),
                c.clone(),
            );
            provenance.insert(
                candidate.provenance.id.clone(),
                candidate.provenance.clone(),
            );
        }
        let hinted = if compacted { 0 } else { n };
        let suggestions: Vec<Value> = item.selected.candidates[..hinted].iter()
                .zip(&item.candidate_documents[..hinted]).map(|(candidate, version)| {
                    let d = &candidate.declaration;
                    Ok(json!({"syntaxId":d.syntax_id,"name":d.name,"doc":document_ref(&refs, version).ok_or("store_unavailable: missing candidate ref")?,
                        "range":d.range}))
                }).collect::<Result<Vec<_>, &'static str>>()?;
        let call = &item.selected.call;
        let label = match text {
            Some(text) => format!("{owner_display}@byte:{}:{text}", call.range.start),
            None => format!("{owner_display}@byte:{}", call.range.start),
        };
        let bound = semantic.call(index);
        if let Some(bound) = bound {
            let c: crate::native_evidence::Coverage = wire_row(&bound.coverage)?;
            coverage.insert(
                (
                    c.producer_id.clone(),
                    c.language.clone(),
                    c.source_set_id.clone(),
                    c.document_path.clone(),
                    c.revision_id.clone(),
                ),
                c,
            );
            for proof in &bound.proofs {
                provenance.insert(proof.id.clone(), wire_row(proof)?);
            }
        }
        let evidence = call_evidence(bound, call_projection(semantic, &call.document))?;
        let mut row = json!({"callId":call.id,"ownerSyntaxId":call.owner_syntax_id,
                "ordinal":call.ordinal,"doc":document_ref(&refs, &item.source.document).ok_or("store_unavailable: missing call ref")?,
                "lines":item.source.lines.map(|lines| json!({"start":lines.start,"end":lines.end})),
                "range":call.range,"calleeRange":call.callee_range,
                "calleeText":text,"calleeTextTruncated":item.selected.callee_text_truncated,
                "binding":evidence.binding,"disposition":evidence.disposition,
                "targetId":evidence.target_id,"boundaryReason":evidence.boundary_reason,
                "evidenceTier":evidence.evidence_tier,"semanticBasis":evidence.semantic_basis,
                "freshness":evidence.freshness,"staleBecause":[],
                "historicalFreshness":evidence.historical_freshness,"projection":evidence.projection});
        // #1852: the call is written in a macro call.
        if item.source.in_macro {
            row["inMacro"] = json!(true);
        }
        // #1855: the call runs in a closure the declaration contains.
        if call.owner_syntax_id != result.owner.selected.declaration.syntax_id {
            row["inClosure"] = json!(true);
        }
        // #944: compact leaves out the byte-offset site label and the optional name
        // hints; `lines` and `calleeText` locate the call.
        if !compacted {
            row["displayKey"] = json!(label);
            row["nativeCandidates"] = json!({"items":suggestions,
                    "omitted":item.selected.omitted.map(|unexamined| unexamined + item.selected.candidates.len().saturating_sub(n)),
                    "complete":false});
        }
        calls.push(row);
    }
    let mut coverage: Vec<_> = coverage.into_values().collect();
    coverage.sort_by(|a, b| {
        (
            &a.producer_id,
            language_rank(&a.language),
            &a.source_set_id,
            &a.document_path,
            &a.revision_id,
        )
            .cmp(&(
                &b.producer_id,
                language_rank(&b.language),
                &b.source_set_id,
                &b.document_path,
                &b.revision_id,
            ))
    });
    let (cut, _) = paging.cut(count, result.calls.len(), limited);
    let truncated = cut.is_some() || clipped;
    let reason = cut.or(clipped.then_some("callee_text"));
    // The callee-text clip shortens a shown spelling, not the list of calls. A section counts
    // its whole relation; a standalone answer counts its calls.
    let (next, raise_limit) = paging.next(count, result.calls.len(), limited);
    let (bound_sites, unproven_sites, from) =
        paging.sites(outgoing_sites(semantic, 0..count), result.before, next);
    // #1674: an external call `compact:true` left out still counts unless proven (#665).
    let unproven_sites = unproven_sites + result.external_unproven as u64;
    let sites = completeness::Sites {
        relation: completeness::Relation::Callees,
        bound: bound_sites,
        unproven: unproven_sites,
        unmeasured: &result.unmeasured,
        more: match completeness::More::of(next, raise_limit) {
            completeness::More::None if result.left_out > 0 => {
                completeness::More::LeftOut(result.left_out as u64)
            }
            more => more,
        },
        offset: from,
        graph: None,
        producer_only: !paging.native(),
        producer_calls: paging.producer_calls(),
        pinned: false,
        omitted_unproven: 0,
    };
    let warnings = call_warnings(
        sites.warning(),
        semantic,
        (0..count).filter_map(|index| semantic.call(index)),
    );
    let (bases, mut provenance) = intern_bases(&mut calls, provenance.into_values())?;
    label_projected_proofs(&mut provenance, semantic, count)?;
    let mut data = json!({"symbolId":result.owner.selected.declaration.syntax_id,
            "stableLookupKey":result.owner.source.stable_lookup_key,"displayKey":owner_display,"calls":calls,"documents":documents,
            "semanticBases":bases,"coverage":coverage,"provenance":provenance,
            "semanticDocuments":semantic.documents,"completeness":sites.value()});
    if let Some(omitted) = result.external_omitted {
        data["externalOmitted"] = json!(omitted);
    }
    // #1700: a standalone page and the offset that continues it, null on the last page.
    let standalone = paging.page("trellis_outgoing_calls", next, result.owner.selected.pin);
    let marked = standalone.is_some();
    if let Some(page) = standalone {
        data["page"] = page;
        if compacted {
            slim_calls(&mut data, "calls", None)?;
        }
    }
    if compacted {
        compact_data(&mut data, "calls");
    }
    // #1790: the first native call carries the answer's status, after compaction so that
    // `defaults` never holds it; the fitter measures the marked page. An Explore section's
    // rows are marked by the section.
    if marked {
        mark_first_call(&mut data, "calls");
    }
    Ok(native::NativeProjection {
        data,
        labels: json!({"warnings":warnings,"partial":!sites.complete() || clipped,
                "truncated":truncated,"truncationReason":reason,"semanticStatus":semantic_status}),
    })
}

/// [`call_graph_reserving`] for a graph that read no producer references: its handoff
/// names no subject.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub fn call_graph(
    id: &Value,
    answer: &mut crate::graph_query::GraphAnswer,
    unmeasured: &crate::store::unmeasured::Unmeasured,
    stable_lookup_key: Option<&str>,
    node_keys: &std::collections::BTreeMap<String, String>,
    tiers: &Tiers,
    compact: bool,
    root: &std::path::Path,
    catching_up: bool,
    modern: bool,
) -> Result<Option<Value>, &'static str> {
    let handoff = Handoff::new(
        &serde_json::Map::new(),
        answer
            .outcome
            .as_ref()
            .map_or(crate::graph_query::GraphDirection::Callees, |result| {
                result.request.direction
            }),
        answer.basis,
        true,
    )
    .ok_or("store_unavailable: producer handoff arguments")?;
    let envelope = call_graph_reserving(
        id,
        answer,
        unmeasured,
        stable_lookup_key,
        node_keys,
        tiers,
        compact,
        root,
        catching_up,
        modern,
        Some(&handoff.reserve()),
    )?;
    // The handoff of a graph that read no producer references.
    Ok(envelope.map(|mut envelope| {
        envelope["data"]["producerHandoff"] = handoff.value(Vec::new(), None);
        envelope
    }))
}

/// Project one rooted call-graph answer inside the response cap (D1, #40).
///
/// A complete answer that does not fit is replaced by the exact contract answer for the
/// largest `maxCalls = k` whose frame fits (`fits(k) && !fits(k + 1)`), re-evaluated over the
/// facts the query already read. The reduction is disclosed by `data.requested` (the caller's
/// values), `truncationReason: "response_bytes"` and `data.responseOmitted`, the nodes and
/// edge groups of the bounded answer left out. `None` means even `k = 0` is too large.
///
/// #665: each distinct semantic basis is emitted once in `data.semanticBases` and proofs
/// carry `basisRef`, as outgoing and incoming calls do. `compact` drops the proof detail
/// (see [`compact_graph`]) and is fitted on its own, smaller frame.
///
/// #1690 (D4): `handoff`, a producer handoff header, is reserved before the native fit. The
/// reservation can move the native byte cut, never the fit rule.
#[allow(clippy::too_many_arguments)]
pub(super) fn call_graph_reserving(
    id: &Value,
    answer: &mut crate::graph_query::GraphAnswer,
    unmeasured: &crate::store::unmeasured::Unmeasured,
    stable_lookup_key: Option<&str>,
    node_keys: &std::collections::BTreeMap<String, String>,
    tiers: &Tiers,
    compact: bool,
    root: &std::path::Path,
    catching_up: bool,
    modern: bool,
    handoff: Option<&Value>,
) -> Result<Option<Value>, &'static str> {
    let Ok(full) = &answer.outcome else {
        return Err("store_unavailable: call graph answer is a contract failure");
    };
    let edges = full.edges.len();
    let nodes = full.nodes.len();
    let requested = answer.requested.clone();
    let basis = json!({"indexGeneration":answer.basis.index_generation.to_string(),
        "indexRevision":answer.basis.index_revision});
    // #1687: the probe of the uncut answer scopes every answer built from it, a response-bytes
    // prefix included (it over-reports only on an answer that is already truncated).
    let gaps = crate::graph_query::SiteGaps::from(unmeasured);
    let build =
        |result: &crate::graph_query::GraphResult, reduced: bool| -> Result<Value, &'static str> {
            // #1701: a deadline cut is named first; it also leaves the relation unsearched.
            let interrupted = result.interrupted.is_some();
            let reason = if interrupted {
                Some("deadline")
            } else if reduced {
                Some("response_bytes")
            } else if result.truncated {
                Some("limit")
            } else {
                None
            };
            let mut projected = serde_json::to_value(result)
                .map_err(|_| "store_unavailable: call graph projection")?;
            // #1687: `result.partial` and `result.warnings` are scoped to the answer's sites,
            // and the envelope repeats them.
            let (partial, warnings) = result.scoped(&gaps);
            let warnings = serde_json::to_value(warnings)
                .map_err(|_| "store_unavailable: call graph projection")?;
            projected["partial"] = json!(partial);
            projected["warnings"] = warnings.clone();
            let mut requested = json!(requested);
            if result.request.direction == crate::graph_query::GraphDirection::Callers {
                requested["direction"] = json!("callers");
                projected["request"]["direction"] = json!("callers");
            }
            let Value::Array(rows) = projected["provenance"].take() else {
                return Err("store_unavailable: call graph provenance projection");
            };
            let mut rows = rows;
            let ordinary_count = rows.len();
            for proof in projected["projectedProvenance"]
                .as_array()
                .into_iter()
                .flatten()
            {
                rows.push(proof["evidence"].clone());
            }
            let (bases, mut provenance) = intern_bases(&mut [], rows)?;
            let historical = provenance.split_off(ordinary_count);
            projected["provenance"] = Value::Array(provenance);
            for (proof, evidence) in projected
                .get_mut("projectedProvenance")
                .and_then(Value::as_array_mut)
                .into_iter()
                .flatten()
                .zip(historical)
            {
                proof["evidence"] = evidence;
            }
            clip_edge_spellings(&mut projected);
            mark_macro_edges(&mut projected, result);
            mark_closures(&mut projected, result, node_keys);
            let omitted = json!({"nodes":nodes - result.nodes.len(),
                "edges":edges - result.edges.len()});
            let mut data = json!({"stableLookupKey":stable_lookup_key,"requested":requested,
                "result":projected,"semanticBases":bases,"responseOmitted":omitted});
            if compact {
                compact_graph(&mut data, node_keys);
            }
            // #1674: the answer's completeness. #1687: `partial` agrees with it by the same
            // scoping: incomplete sites or a historical semantic overlay.
            let sites = graph_sites(result, unmeasured, reduced, node_keys);
            data["completeness"] = sites.value();
            debug_assert_eq!(
                partial,
                !sites.complete() || !result.semantic_projections.is_empty()
            );
            let semantic_status = semantic_status(
                tiers,
                result
                    .nodes
                    .iter()
                    .map(|node| node.declaration.document.language.as_str()),
            );
            Ok(
                json!({"schemaVersion":1,"requestId":id,"workspace":root,"catchingUp":catching_up,
            "evidenceBasis":basis,"data":data,
            "warnings":warnings,"partial":partial,"truncated":result.truncated || interrupted,
            "truncationReason":reason,"semanticStatus":semantic_status}),
            )
        };
    let fits = |envelope: &Value| -> bool {
        let reserved;
        let envelope = match handoff {
            Some(handoff) => {
                let mut with = envelope.clone();
                with["data"]["producerHandoff"] = handoff.clone();
                reserved = with;
                &reserved
            }
            None => envelope,
        };
        fits_with_reference_reservation(
            "trellis_call_graph",
            envelope,
            modern,
            super::wire::RESPONSE_BYTES,
        )
    };
    fit_call_graph(
        build(full, false)?,
        edges,
        |edge_count| {
            let result = answer
                .prefix(edge_count)
                .map_err(|_| "store_unavailable: call graph prefix")?;
            build(&result, true)
        },
        fits,
    )
    .map(|envelope| {
        envelope.map(|mut envelope| {
            envelope["data"]["producerCalls"] = ProducerRows::default().sidecar(0);
            envelope["data"]["references"] = ProducerRows::default().sidecar(0);
            envelope["data"]["referenceCoverage"] = completeness::reference_coverage(0);
            envelope
        })
    })
}

/// #1701: the nodes a graph's completeness could name (unproven sites, unexpanded nodes),
/// whose stable lookup keys it gives.
pub fn graph_named_nodes(
    result: &crate::graph_query::GraphResult,
) -> std::collections::BTreeSet<&str> {
    use crate::graph_query::BoundaryReason as B;
    result
        .edges
        .iter()
        .filter(|edge| !matches!(edge.boundary_reason, B::None | B::External | B::NodeLimit))
        .map(|edge| result.request.direction.owner(edge))
        .chain(
            result
                .frontier
                .iter()
                .filter(|row| row.reason == crate::graph_query::FrontierReason::Evidence)
                .map(|row| row.node_id.as_str()),
        )
        .chain(result.interrupted.iter().flatten().map(String::as_str))
        .collect()
}

/// #1674: a graph's call sites. Bound: edges the graph traversed or ended at an external
/// target. Unproven: edges cut by missing, unresolved, ambiguous, dispatch, stale or pending
/// evidence, and in caller mode the counted candidate sites an evidence cut left unread. The
/// graph's own bounds (depth, nodes, calls, filters, response bytes) cut the relation, and so
/// does a closure that no named function holds (#1855).
fn graph_sites<'a>(
    result: &crate::graph_query::GraphResult,
    unmeasured: &'a crate::store::unmeasured::Unmeasured,
    reduced: bool,
    node_keys: &std::collections::BTreeMap<String, String>,
) -> completeness::Sites<'a> {
    use crate::graph_query::BoundaryReason as B;
    let (mut bound, mut unproven) = (0_u64, result.omitted.evidence.unwrap_or(0));
    let mut node_limit = false;
    // #1701: unproven sites by (node, reason). A caller graph's unproven sites are the
    // evidence frontier of the node they would call; a callee graph's are its owners' edges.
    let mut groups: std::collections::BTreeMap<(String, u8), (B, u64)> = Default::default();
    let mut group = |node: &str, reason: B, sites: u64| {
        if sites > 0 {
            groups
                .entry((node.to_owned(), reason as u8))
                .or_insert((reason, 0))
                .1 += sites;
        }
    };
    for edge in &result.edges {
        match edge.boundary_reason {
            B::None | B::External => bound += edge.call_site_count,
            B::NodeLimit => node_limit = true,
            reason => {
                unproven += edge.call_site_count;
                group(
                    result.request.direction.owner(edge),
                    reason,
                    edge.call_site_count,
                );
            }
        }
    }
    for row in &result.frontier {
        if row.reason == crate::graph_query::FrontierReason::Evidence
            && let Some(reason) = row.boundary_reason
        {
            group(&row.node_id, reason, row.omitted_calls);
        }
    }
    let order: std::collections::BTreeMap<&str, usize> = result
        .nodes
        .iter()
        .enumerate()
        .map(|(index, node)| (node.declaration.syntax_id.as_str(), index))
        .collect();
    let name = |id: &str| completeness::NamedNode {
        syntax_id: id.to_owned(),
        lookup_key: node_keys.get(id).cloned(),
    };
    let mut ranked: Vec<_> = groups.into_iter().collect();
    ranked.sort_by_key(|((node, reason), (_, sites))| {
        (
            std::cmp::Reverse(*sites),
            order.get(node.as_str()).copied().unwrap_or(usize::MAX),
            *reason,
        )
    });
    let unexpanded = result.interrupted.as_deref().unwrap_or_default();
    let detail = completeness::GraphDetail {
        unproven: ranked
            .into_iter()
            .take(completeness::NAMED)
            .map(|((node, _), (reason, sites))| completeness::UnprovenGroup {
                node: name(&node),
                reason,
                sites,
            })
            .collect(),
        unexpanded: unexpanded
            .iter()
            .take(completeness::NAMED)
            .map(|id| name(id))
            .collect(),
        unexpanded_nodes: unexpanded.len() as u64,
    };
    let bounded = result.truncated
        || node_limit
        || result.omitted.filtered > 0
        || result.omitted.call_limit > 0
        || result.omitted.response_bytes > 0;
    completeness::Sites {
        relation: match result.request.direction {
            crate::graph_query::GraphDirection::Callers => completeness::Relation::Callers,
            crate::graph_query::GraphDirection::Callees => completeness::Relation::Callees,
        },
        bound,
        unproven,
        unmeasured,
        more: if result.interrupted.is_some() {
            completeness::More::Deadline
        } else if reduced {
            completeness::More::Bytes
        } else if bounded {
            completeness::More::Bounds
        } else if result
            .frontier
            .iter()
            .any(|row| row.reason == crate::graph_query::FrontierReason::Closure)
        {
            match result.request.direction {
                crate::graph_query::GraphDirection::Callers => completeness::More::Closure,
                crate::graph_query::GraphDirection::Callees => completeness::More::LeftOut(
                    result
                        .frontier
                        .iter()
                        .filter(|row| row.reason == crate::graph_query::FrontierReason::Closure)
                        .map(|row| row.omitted_calls)
                        .sum(),
                ),
            }
        } else {
            completeness::More::None
        },
        offset: 0,
        graph: Some(detail),
        producer_only: false,
        producer_calls: 0,
        pinned: false,
        omitted_unproven: 0,
    }
}

/// #1852: an edge whose every call site is written in a macro call carries `inMacro:true`. An
/// edge with other sites too carries nothing: a callers list shows each site.
fn mark_macro_edges(projected: &mut Value, result: &crate::graph_query::GraphResult) {
    for (edge, source) in projected["edges"]
        .as_array_mut()
        .into_iter()
        .flatten()
        .zip(&result.edges)
    {
        if source.macro_call_sites == source.call_site_count {
            edge["inMacro"] = json!(true);
        }
    }
}

/// #1855: a closure node has no name of its own. It carries `inClosure:true` and the stable
/// lookup key of its nearest named function, null when no named function holds it.
fn mark_closures(
    projected: &mut Value,
    result: &crate::graph_query::GraphResult,
    node_keys: &std::collections::BTreeMap<String, String>,
) {
    for (node, closure) in projected["nodes"]
        .as_array_mut()
        .into_iter()
        .flatten()
        .zip(&result.nodes)
        .filter(|(_, node)| crate::closures::is_closure(&node.declaration))
    {
        let key = node_keys.get(&closure.declaration.syntax_id);
        node["declaration"]["stableLookupKey"] = json!(key);
        node["declaration"]["inClosure"] = json!(true);
    }
}

/// #724: clip each edge call's `spelling` to `calleeTextBytes` (1024 UTF-8 bytes) on a
/// scalar boundary, as outgoing calls clip `calleeText`, and mark a clipped call with
/// `spellingTruncated:true`. A spelling that fits is unchanged and carries no flag.
fn clip_edge_spellings(result: &mut Value) {
    for edge in result["edges"].as_array_mut().into_iter().flatten() {
        let Some(call) = edge["call"].as_object_mut() else {
            continue;
        };
        let Some(Value::String(spelling)) = call.get_mut("spelling") else {
            continue;
        };
        if spelling.len() <= CALLEE_TEXT_BYTES {
            continue;
        }
        let end = (0..=CALLEE_TEXT_BYTES)
            .rev()
            .find(|&end| spelling.is_char_boundary(end))
            .unwrap_or(0);
        spelling.truncate(end);
        call.insert("spellingTruncated".into(), Value::Bool(true));
    }
}

/// The advertised `calleeTextBytes` cap on exported callee text.
const CALLEE_TEXT_BYTES: usize = 1024;

/// #665 compact graph: keep the graph (node keys, names, kinds, roles and paths; edge
/// endpoints, call spellings, visits, boundaries and binding resolutions), frontiers, omissions,
/// hints, warnings and completeness, and drop the proof detail: `semanticBases`, the
/// result's `coverage`, `provenance` and `projectedProvenance`, each edge's `binding`
/// (replaced by its `resolution`, null without one), each node declaration's header,
/// ancestors, keys, ranges, revision and proof, and each call's ID, owner, ordinal, ranges,
/// document, revision, regions and proof.
/// #715: each node declaration adds its `stableLookupKey` from `node_keys` (null without
/// one), the durable handle for follow-up calls.
/// #1672: a node's document becomes its `path`, and each field in [`GRAPH_DEFAULTS`] takes
/// its most common value once in `result.defaults`, left out of the rows that have it.
fn compact_graph(data: &mut Value, node_keys: &std::collections::BTreeMap<String, String>) {
    if let Some(fields) = data.as_object_mut() {
        fields.remove("semanticBases");
    }
    let result = &mut data["result"];
    if let Some(fields) = result.as_object_mut() {
        fields.remove("coverage");
        fields.remove("provenance");
        fields.remove("projectedProvenance");
    }
    for node in result["nodes"].as_array_mut().into_iter().flatten() {
        if let Some(declaration) = node["declaration"].as_object_mut() {
            for field in [
                "ancestors",
                "key",
                "lookupKey",
                "nameRange",
                "range",
                "header",
                "revisionId",
                "provenanceId",
            ] {
                declaration.remove(field);
            }
            if let Some(document) = declaration.remove("document") {
                for field in ["path", "sourceSetId", "language"] {
                    declaration.insert(field.into(), document[field].clone());
                }
            }
            let key = declaration
                .get("syntaxId")
                .and_then(Value::as_str)
                .and_then(|sid| node_keys.get(sid));
            declaration.insert("stableLookupKey".into(), json!(key));
        }
    }
    for edge in result["edges"].as_array_mut().into_iter().flatten() {
        if let Some(call) = edge["call"].as_object_mut() {
            call.retain(|field, _| matches!(field.as_str(), "spelling" | "spellingTruncated"));
        }
        if let Some(fields) = edge.as_object_mut() {
            let resolution = fields
                .remove("binding")
                .and_then(|binding| binding.get("resolution").cloned())
                .unwrap_or(Value::Null);
            fields.insert("resolution".into(), resolution);
            // Absent freshness is null, so a hoisted default never stands for absence.
            for field in ["effectiveFreshness", "historicalFreshness"] {
                fields.entry(field).or_insert(Value::Null);
            }
        }
    }
    let mut defaults = serde_json::Map::new();
    let (nodes, edges) = GRAPH_DEFAULTS;
    hoist_defaults(
        result["nodes"]
            .as_array_mut()
            .into_iter()
            .flatten()
            .filter_map(|node| node["declaration"].as_object_mut())
            .collect(),
        nodes,
        &mut defaults,
    );
    hoist_defaults(
        result["edges"]
            .as_array_mut()
            .into_iter()
            .flatten()
            .filter_map(Value::as_object_mut)
            .collect(),
        edges,
        &mut defaults,
    );
    result["defaults"] = Value::Object(defaults);
}

/// Compact call-graph fields (#1672) written once in `result.defaults`: node declaration
/// fields, then edge fields. Every node or edge carries each before hoisting.
const GRAPH_DEFAULTS: (&[&str], &[&str]) = (
    &["sourceSetId", "language", "role", "kind"],
    &[
        "boundaryReason",
        "callSiteCount",
        "effectiveFreshness",
        "historicalFreshness",
    ],
);

/// #1672: write each field's most common value among `objects` once in `defaults` (the
/// first such value on a tie) and leave it out of the objects that carry it, when at least
/// two objects share it. A field already in `defaults` keeps that value. A field defaults
/// only when every object carries it, so an absent field always reads as the default and a
/// reader never adds a field the object's type does not have.
pub(super) fn hoist_defaults(
    mut objects: Vec<&mut serde_json::Map<String, Value>>,
    fields: &[&str],
    defaults: &mut serde_json::Map<String, Value>,
) {
    for field in fields {
        if objects.iter().any(|object| !object.contains_key(*field)) {
            continue;
        }
        let value = match defaults.get(*field) {
            Some(value) => value.clone(),
            None => {
                let mut counts: Vec<(&Value, usize)> = Vec::new();
                for value in objects.iter().filter_map(|object| object.get(*field)) {
                    match counts.iter_mut().find(|(seen, _)| *seen == value) {
                        Some((_, count)) => *count += 1,
                        None => counts.push((value, 1)),
                    }
                }
                let Some(most) = counts.iter().map(|(_, count)| *count).max() else {
                    continue;
                };
                // One object alone gains nothing from a shared value.
                if most < 2 {
                    continue;
                }
                let Some((value, _)) = counts.into_iter().find(|(_, count)| *count == most) else {
                    continue;
                };
                value.clone()
            }
        };
        for object in &mut objects {
            if object.get(*field) == Some(&value) {
                object.remove(*field);
            }
        }
        defaults.insert((*field).to_owned(), value);
    }
}

fn fit_call_graph(
    complete: Value,
    edges: usize,
    mut prefix: impl FnMut(usize) -> Result<Value, &'static str>,
    mut fits: impl FnMut(&Value) -> bool,
) -> Result<Option<Value>, &'static str> {
    if fits(&complete) {
        return Ok(Some(complete));
    }
    let mut retained = None;
    for edge_count in 0..edges {
        let envelope = prefix(edge_count)?;
        if !fits(&envelope) {
            break;
        }
        retained = Some(envelope);
    }
    Ok(retained)
}

/// [`incoming_page`]'s first page, naming compact callers by their syntax IDs.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub fn incoming(
    id: &Value,
    result: crate::store::mcp_read::McpIncomingWithLines,
    semantic: &crate::store::McpSemantic,
    tiers: &Tiers,
    compact: bool,
    root: &std::path::Path,
    catching_up: bool,
    modern: bool,
) -> Result<Option<Value>, &'static str> {
    incoming_page(
        id,
        result,
        semantic,
        tiers,
        compact,
        Paging::FIRST,
        root,
        catching_up,
        modern,
    )
}

/// Project a name-matched reverse lookup. Each caller carries its own call's selected
/// binding, if any; the name match itself establishes no binding. #1700: the page starts at
/// the relation's `offset`th kept caller, and compact rows name their callers by the given
/// stable keys.
#[allow(clippy::too_many_arguments)]
pub fn incoming_page(
    id: &Value,
    result: crate::store::mcp_read::McpIncomingWithLines,
    semantic: &crate::store::McpSemantic,
    tiers: &Tiers,
    compact: bool,
    paging: Paging,
    root: &std::path::Path,
    catching_up: bool,
    modern: bool,
) -> Result<Option<Value>, &'static str> {
    let build = |count, emitted| {
        let paging = paging.emitting(emitted);
        native::incoming_rows(
            &result,
            semantic,
            tiers,
            native::RetainedRows {
                range: 0..count,
                compact,
                local_closure: false,
                producer_calls: 0,
                paging: Some(paging),
                section: None,
            },
            native::IncomingOmitted {
                bound_elsewhere: result.bound_elsewhere_omitted,
                points_elsewhere: result.points_elsewhere_omitted,
                points_elsewhere_unproven: result.points_elsewhere_unproven,
            },
        )
        .map(|projection| projection.envelope(id, result.selected.selected.pin, root, catching_up))
        .and_then(|envelope| paging.references(envelope, "callers", compact))
    };
    let fits = |envelope: &Value| {
        fits_with_reference_reservation(
            "trellis_incoming_calls",
            envelope,
            modern,
            super::wire::RESPONSE_BYTES,
        )
    };
    if !fits(&build(0, 0)?) {
        return Ok(None);
    }
    let mut count = 0;
    while count < result.calls.len() && fits(&build(count + 1, 0)?) {
        count += 1;
    }
    if count == 0 && !result.calls.is_empty() {
        return Ok(None);
    }
    // #1690: producer references follow the native segment once it ends on this page.
    let room = paging.reference_room(count, result.calls.len(), result.has_more);
    let emitted = fit_references("trellis_incoming_calls", modern, room, |emitted| {
        build(count, emitted)
    })?;
    if count == 0 && emitted == 0 && room > 0 {
        return Ok(None);
    }
    Ok(Some(build(count, emitted)?))
}

/// #1674: the callers in `range` proven here, and those, with the `pointsElsewhere` callers
/// the scan left out, that could still call the selected declaration. `semantic` is aligned
/// with `result.calls`.
pub(super) fn incoming_sites(
    result: &crate::store::mcp_read::McpIncomingWithLines,
    semantic: &crate::store::McpSemantic,
    range: std::ops::Range<usize>,
) -> (u64, u64) {
    use crate::store::BindingMatch;
    let selected = &result.selected.selected.declaration.syntax_id;
    let (mut bound, mut unproven) = (0_u64, result.points_elsewhere_unproven);
    for index in range {
        match BindingMatch::site(semantic.call(index), selected) {
            Some(true) => bound += 1,
            Some(false) => unproven += 1,
            None => {}
        }
    }
    (bound, unproven)
}

/// #1674: the calls in `range` whose fresh binding names their target (a dispatch call names
/// its trait method), and the others. `semantic` is aligned with the calls.
pub(super) fn outgoing_sites(
    semantic: &crate::store::McpSemantic,
    range: std::ops::Range<usize>,
) -> (u64, u64) {
    let bound = range
        .clone()
        .filter(|index| {
            semantic
                .call(*index)
                .is_some_and(crate::store::CallSemantic::names_target)
        })
        .count() as u64;
    (bound, range.len() as u64 - bound)
}

fn project_incoming(
    result: &crate::store::mcp_read::McpIncomingWithLines,
    semantic: &crate::store::McpSemantic,
    tiers: &Tiers,
    compact: bool,
    count: usize,
    paging: Paging,
) -> Result<native::NativeProjection, &'static str> {
    use crate::store::BindingMatch;
    use std::collections::BTreeMap;
    let owner = &result.selected.selected;
    let (documents, refs) = document_table(
        result.calls[..count]
            .iter()
            .map(|item| &item.source.document),
    )?;
    let mut coverage = BTreeMap::new();
    let mut provenance = BTreeMap::new();
    for row in &owner.coverage {
        coverage.insert(
            (
                row.producer_id.clone(),
                row.language.clone(),
                row.source_set_id.clone(),
                row.document_path.clone(),
                row.revision_id.clone(),
            ),
            row.clone(),
        );
    }
    for row in &owner.provenance {
        provenance.insert(row.id.clone(), row.clone());
    }
    let mut callers = Vec::new();
    // #994 (owner ruling 2026-11-26, option B): emitted callers per binding match. #1638
    // (owner ruling 2026-12-10): `pointsElsewhere` also counts the callers the scan left out.
    let mut matches = [0_u64; 4];
    matches[BindingMatch::PointsElsewhere as usize] = result.points_elsewhere_omitted;
    for (index, item) in result.calls[..count].iter().enumerate() {
        let call = &item.call;
        let version = &item.source.document;
        if *call.document != version.document
            || *call.revision_id != *version.revision_id
            || *call.provenance_id != *version.provenance_id
            || *item.caller.document != version.document
            || *item.caller.revision_id != *version.revision_id
            || *item.caller.provenance_id != *version.provenance_id
            || item.provenance.id != version.provenance_id
            || item.provenance.content_hash != version.content_hash
            || item.content_hash != version.content_hash
            || item.coverage.document_path != version.document.path
            || item.coverage.source_set_id != version.document.source_set_id
            || item.coverage.revision_id != version.revision_id
        {
            return Err("store_unavailable: incoming proof mismatch");
        }
        let callee_range = call
            .callee_range
            .as_ref()
            .ok_or("store_unavailable: missing callee range")?;
        coverage.insert(
            (
                item.coverage.producer_id.clone(),
                item.coverage.language.clone(),
                item.coverage.source_set_id.clone(),
                item.coverage.document_path.clone(),
                item.coverage.revision_id.clone(),
            ),
            item.coverage.clone(),
        );
        provenance.insert(item.provenance.id.clone(), item.provenance.clone());
        let bound = semantic.call(index);
        if let Some(bound) = bound {
            let c: crate::native_evidence::Coverage = wire_row(&bound.coverage)?;
            coverage.insert(
                (
                    c.producer_id.clone(),
                    c.language.clone(),
                    c.source_set_id.clone(),
                    c.document_path.clone(),
                    c.revision_id.clone(),
                ),
                c,
            );
            for proof in &bound.proofs {
                provenance.insert(proof.id.clone(), wire_row(proof)?);
            }
        }
        let tag = BindingMatch::of(bound, &owner.declaration.syntax_id);
        matches[tag as usize] += 1;
        let evidence = call_evidence(bound, call_projection(semantic, &call.document))?;
        let mut row = json!({"callId":call.id,"ownerSyntaxId":call.owner_syntax_id,
                "callerDisplayKey":crate::references::display_key(&item.caller),"callerRole":item.caller.role,
                "doc":document_ref(&refs, version).ok_or("store_unavailable: missing caller ref")?,
                "lines":item.source.lines.map(|lines| json!({"start":lines.start,"end":lines.end})),
                "range":call.range,"calleeRange":callee_range,"calleeText":item.callee_text,
                "matchedBy":"name","binding":evidence.binding,"disposition":evidence.disposition,
                "targetId":evidence.target_id,"boundaryReason":evidence.boundary_reason,
                "evidenceTier":evidence.evidence_tier,"semanticBasis":evidence.semantic_basis,
                "freshness":evidence.freshness,"staleBecause":[],
                "historicalFreshness":evidence.historical_freshness,"projection":evidence.projection,
                "bindingMatch":tag.as_str()});
        if item.source.in_macro {
            row["inMacro"] = json!(true);
        }
        // #1852: the caller is a closure; a compact row's key is its nearest named function's.
        if crate::closures::is_closure(&item.caller) {
            row["inClosure"] = json!(true);
        }
        callers.push(row);
    }
    let mut coverage: Vec<_> = coverage.into_values().collect();
    coverage.sort_by(|a, b| {
        (
            &a.producer_id,
            language_rank(&a.language),
            &a.source_set_id,
            &a.document_path,
            &a.revision_id,
        )
            .cmp(&(
                &b.producer_id,
                language_rank(&b.language),
                &b.source_set_id,
                &b.document_path,
                &b.revision_id,
            ))
    });
    let (reason, _) = paging.cut(count, result.calls.len(), result.has_more);
    let truncated = reason.is_some();
    // A section has counted its own sites; a standalone answer counts its callers here.
    let (next, raise_limit) = paging.next(count, result.calls.len(), result.has_more);
    let page_sites = match paging {
        Paging::Section(_) => (0, 0),
        Paging::Standalone { .. } => incoming_sites(result, semantic, 0..count),
    };
    let (bound_sites, unproven_sites, from) = paging.sites(page_sites, result.before, next);
    // #1795: a pinned last page past offset 0 counts the whole relation (#1700).
    let pinned = paging.offset() > 0 && from == 0;
    let sites = completeness::Sites {
        relation: completeness::Relation::Callers,
        bound: bound_sites,
        unproven: unproven_sites,
        unmeasured: &result.unmeasured,
        // #1855: no call names a closure, so an empty list says nothing of who runs it.
        more: if crate::closures::is_closure(&owner.declaration) {
            completeness::More::Unnamed
        } else {
            completeness::More::of(next, raise_limit)
        },
        offset: from,
        graph: None,
        producer_only: !paging.native(),
        producer_calls: paging.producer_calls(),
        pinned,
        omitted_unproven: if result.points_elsewhere_omitted > 0 {
            result.points_elsewhere_unproven
        } else {
            0
        },
    };
    let warnings = call_warnings(
        sites.warning(),
        semantic,
        (0..count).filter_map(|index| semantic.call(index)),
    );
    let (bases, mut provenance) = intern_bases(&mut callers, provenance.into_values())?;
    label_projected_proofs(&mut provenance, semantic, count)?;
    let semantic_status = semantic_status(
        tiers,
        std::iter::once(owner.declaration.document.language.as_str()).chain(
            documents
                .iter()
                .filter_map(|document| document["document"]["language"].as_str()),
        ),
    );
    let binding_matches: serde_json::Map<String, Value> = BindingMatch::ALL
        .iter()
        .zip(matches)
        .map(|(tag, count)| (tag.as_str().to_owned(), json!(count)))
        .collect();
    let mut data = json!({
            "symbolId":owner.declaration.syntax_id,"displayKey":crate::references::display_key(&owner.declaration),
            "stableLookupKey":result.selected.source.stable_lookup_key,
            "match":{"basis":"name","sameNameDeclarations":result.same_name_declarations,
                "limitations":["aliases","functionValues","reExports","dynamicDispatch",
                    "opaqueMacros","sameNameDeclarations"]},
            "callers":callers,
            "bindingMatches":binding_matches,
            "completeness":sites.value(),
            "documents":documents,"semanticBases":bases,"coverage":coverage,
            "scopeCoverage":language_status(&result.scope, tiers),
            "provenance":provenance,"semanticDocuments":semantic.documents});
    // #724: callers excluded because their fresh, direct binding targets another
    // declaration. Present only when some were excluded.
    if result.bound_elsewhere_omitted > 0 {
        data["boundElsewhereOmitted"] = json!(result.bound_elsewhere_omitted);
    }
    // #1638: `pointsElsewhere` callers left out by default. Present only when some were.
    if result.points_elsewhere_omitted > 0 {
        data["pointsElsewhereOmitted"] = json!(result.points_elsewhere_omitted);
    }
    // #1700: a standalone page and the offset that continues it, null on the last page.
    let standalone = paging.page("trellis_incoming_calls", next, owner.pin);
    let marked = standalone.is_some();
    if let Some(page) = standalone {
        data["page"] = page;
        if compact && let Paging::Standalone { caller_keys, .. } = paging {
            slim_calls(&mut data, "callers", caller_keys)?;
        }
    }
    if compact {
        compact_data(&mut data, "callers");
        // #944: the other languages' rows count no native tuple of the searched scope.
        let searched = owner.declaration.document.language.as_str();
        data["scopeCoverage"] = Value::Array(
            LANGUAGES
                .into_iter()
                .zip(&result.scope)
                .zip(language_status(&result.scope, tiers))
                .filter(|((language, row), _)| {
                    *language == searched || row.iter().any(|count| *count != 0)
                })
                .map(|(_, status)| status)
                .collect(),
        );
    }
    // #1790: as for outgoing calls, after compaction.
    if marked {
        mark_first_call(&mut data, "callers");
    }
    Ok(native::NativeProjection {
        data,
        labels: json!({"warnings":warnings,"partial":!sites.complete(),
                "truncated":truncated,"truncationReason":reason,"semanticStatus":semantic_status}),
    })
}

#[cfg(test)]
mod outgoing_tests;

#[cfg(test)]
mod coverage_note_tests;

#[cfg(test)]
mod completeness_tests;

/// Single complete selected source range; both serialized copies must fit.
pub fn source(
    id: &Value,
    result: crate::store::mcp_read::McpSource,
    root: &std::path::Path,
    catching_up: bool,
    modern: bool,
) -> Option<Value> {
    let envelope = json!({
        "schemaVersion":1,"requestId":id,"workspace":root,"catchingUp":catching_up,
        "evidenceBasis":{"indexGeneration":result.pin.index_generation.to_string(),
            "indexRevision":result.pin.index_revision},
        "data":native::source_value(&result),
        "warnings":[{"code":"syntaxOnly","message":"This answer is syntax-derived",
            "provenanceId":null}],
        "partial":false,"truncated":false,"truncationReason":null,
    });
    let frame = json!({"jsonrpc":"2.0","id":id,
        "result":super::tools::result("trellis_read_source", envelope.clone(), modern)});
    (serde_json::to_vec(&frame).ok()?.len() < super::wire::RESPONSE_BYTES).then_some(envelope)
}

#[cfg(test)]
mod incoming_tests;

#[cfg(test)]
mod source_tests;

#[cfg(test)]
mod call_graph_tests;

/// #528 response-size regressions on this repository's real shapes: the owner's live
/// `incoming_calls` on `index_workspace` returned ~62 KB and stopped at 12 callers because
/// each semantic caller repeated an ~800-byte basis in the item and again in its proof.
#[cfg(test)]
mod size_tests;
