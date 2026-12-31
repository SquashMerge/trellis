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

/// #1966: a use of the selected function that its callers by name leave out. `one_body`: the
/// name can only run this body, so its fresh evidence is `boundHere`. Older evidence is no proof
/// (#2046).
pub(super) fn use_row(found: &crate::store::mcp_read::McpUse, one_body: bool) -> Value {
    use crate::store::BindingMatch;
    let label = if found.call {
        "call"
    } else if found.import {
        "import"
    } else {
        "reference"
    };
    let binding = if one_body && found.fresh {
        BindingMatch::BoundHere
    } else {
        BindingMatch::PointsHere
    };
    let mut row = json!({"document":found.document,"range":found.range,
        "lines":found.lines.map(|lines| json!({"start":lines.start,"end":lines.end})),
        "ownerSyntaxId":found.owner_id,"callerLookupKey":found.caller_lookup_key,
        "callerRole":found.role,"use":label,"bindingMatch":binding.as_str(),
        "evidenceTier":"semantic","freshness":if found.fresh {"fresh"} else {"possiblyStale"}});
    if found.in_closure {
        row["inClosure"] = json!(true);
    }
    if found.maybe_call {
        row["maybeCall"] = json!(true);
    }
    row
}

/// [`use_row`] in a compact answer: a use at a file's top level names only the file.
pub(super) fn compact_use(row: &Value) -> Value {
    let document = &row["document"];
    let mut slim = json!({"path":document["path"],"sourceSetId":document["sourceSetId"],
        "language":document["language"],"line":row["lines"]["start"],"use":row["use"],
        "bindingMatch":row["bindingMatch"],"callerRole":row["callerRole"],"evidenceTier":row["evidenceTier"],
        "freshness":row["freshness"]});
    for field in ["callerLookupKey", "inClosure", "maybeCall"] {
        if let Some(value) = row.get(field).filter(|value| !value.is_null()) {
            slim[field] = value.clone();
        }
    }
    slim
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
        "sourceLines":crate::store::mcp_read::SOURCE_LINES,"defaultLimit":20,
        "maxLimit":50,"pageBytes":super::architecture::PAGE_BYTES,"calleeTextBytes":CALLEE_TEXT_BYTES,
        "hintWorkMs":1000,"deadlineMs":deadline_ms,"concurrency":super::admission::MAX_ACTIVE}},
      "warnings":[],"partial":partial,"truncated":false,"truncationReason":null})
}

/// #1941: what the workspace overview suggests next.
const NEXT_CALL: &str = "To list the callers of a function, pass `target:\"<path>::<name>\"`, `kind:\"symbol\"` and `aspects:[\"callers\"]`.";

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
        // #1941: the largest first, else in inventory order.
        items.sort_by_key(|item| {
            let row = &item["row"];
            let count = if item["type"] == "app" {
                &row["app"]["fileCount"]
            } else {
                &row["fileCount"]
            };
            std::cmp::Reverse(count.as_u64())
        });
    }
    let meta = json!({"workspaceLabel":data["workspaceLabel"],"limits":data["limits"],
        "apps":{"state":apps["state"]},"next":NEXT_CALL});
    (fixed, items, meta)
}

/// [`line_bytes`] of the tool `name`, whose text summary the line holds.
fn line_bytes_of(name: &str, id: &Value, envelope: &Value, modern: bool) -> usize {
    let result = super::tools::result(name, envelope.clone(), modern);
    serde_json::to_vec(&json!({"jsonrpc":"2.0","id":id,"result":result}))
        .map_or(usize::MAX, |line| line.len() + 1)
}

#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;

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

pub(super) mod targets;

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

/// What `staleEvidence` says of evidence that is only possibly stale.
pub(super) const POSSIBLY_STALE: &str = "At least one returned provenance is possibly stale.";

/// Warnings-v1 for the emitted calls (#467): stale evidence and targets, ambiguous
/// bindings and, when no producer covers them, `syntaxOnly` carrying the producer note.
/// None is about how the list stands: its completeness has the reasons (#1972).
fn call_warnings<'a>(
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
                    keys.insert((1, None), ("staleEvidence", POSSIBLY_STALE));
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
    keys.into_iter()
        .map(|((_, provenance), (code, message))| {
            json!({"code":code,"message":message,"provenanceId":provenance})
        })
        .collect()
}

/// The DTO of a page of calls, `section`'s place and site counts in its relation; it performs no
/// admission, IO or timing.
fn project_outgoing(
    result: &crate::store::mcp_read::McpOutgoingWithLines,
    semantic: &crate::store::McpSemantic,
    tiers: &Tiers,
    shown: &[usize],
    section: completeness::Section,
) -> Result<native::NativeProjection, &'static str> {
    use std::collections::BTreeMap;
    let owner_display = crate::references::display_key(&result.owner.selected.declaration);
    let versions = result.calls.iter().zip(shown).flat_map(|(item, shown)| {
        std::iter::once(&item.source.document).chain(item.candidate_documents[..*shown].iter())
    });
    let (documents, refs) = document_table(versions)?;
    // The answer's languages, shown hints included.
    let languages: Vec<&str> =
        std::iter::once(result.owner.selected.declaration.document.language.as_str())
            .chain(result.calls.iter().zip(shown).flat_map(|(item, n)| {
                std::iter::once(&item.source.document)
                    .chain(&item.candidate_documents[..*n])
                    .map(|version| version.document.language.as_str())
            }))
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
    let mut clipped = false;
    for (index, item) in result.calls.iter().enumerate() {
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
        let suggestions: Vec<Value> = item.selected.candidates[..n].iter()
                .zip(&item.candidate_documents[..n]).map(|(candidate, version)| {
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
                "historicalFreshness":evidence.historical_freshness,"projection":evidence.projection,
                "displayKey":label,
                "nativeCandidates":{"items":suggestions,
                    "omitted":item.selected.omitted.map(|unexamined| unexamined + item.selected.candidates.len().saturating_sub(n)),
                    "complete":false}});
        // #1852: the call is written in a macro call.
        if item.source.in_macro {
            row["inMacro"] = json!(true);
        }
        // #1855: the call runs in a closure the declaration contains.
        if call.owner_syntax_id != result.owner.selected.declaration.syntax_id {
            row["inClosure"] = json!(true);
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
    let cut = result.has_more.then_some("limit");
    let truncated = cut.is_some() || clipped;
    let reason = cut.or(clipped.then_some("callee_text"));
    // The callee-text clip shortens a shown spelling, not the list of calls.
    let sites = completeness::Sites {
        relation: completeness::Relation::Callees,
        tally: section.tally,
        unmeasured: &result.unmeasured,
        more: match result.left_out {
            0 => completeness::More::None,
            calls => completeness::More::LeftOut(calls as u64),
        },
        constructor_calls: false,
        exported_in_value: false,
        mostly_uses: None,
        page: section.page,
        producer_calls: section.producer_calls,
    };
    let warnings = call_warnings(
        semantic,
        (0..result.calls.len()).filter_map(|index| semantic.call(index)),
    );
    let (bases, mut provenance) = intern_bases(&mut calls, provenance.into_values())?;
    label_projected_proofs(&mut provenance, semantic, result.calls.len())?;
    let data = json!({"symbolId":result.owner.selected.declaration.syntax_id,
            "stableLookupKey":result.owner.source.stable_lookup_key,"displayKey":owner_display,"calls":calls,"documents":documents,
            "semanticBases":bases,"coverage":coverage,"provenance":provenance,
            "semanticDocuments":semantic.documents,"completeness":sites.value()});
    Ok(native::NativeProjection {
        data,
        labels: json!({"warnings":warnings,"partial":!sites.complete() || truncated,
                "truncated":truncated,"truncationReason":reason,"semanticStatus":semantic_status}),
    })
}

/// The advertised `calleeTextBytes` cap on exported callee text.
const CALLEE_TEXT_BYTES: usize = 1024;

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

#[cfg(test)]
thread_local! {
    /// The native calls tallied on this thread (#1972 tests).
    static TALLIED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The native calls tallied on this thread since the last call.
#[cfg(test)]
pub(super) fn take_tallied_for_tests() -> usize {
    TALLIED.with(|calls| calls.replace(0))
}

/// #1674: the callers proven here, and those that could still call the selected declaration, by
/// what their bindings say (#1946). `semantic` is aligned with `result.calls`.
pub(super) fn tally_callers(
    result: &crate::store::mcp_read::McpIncomingWithLines,
    semantic: &crate::store::McpSemantic,
) -> completeness::Tally {
    use crate::store::BindingMatch;
    #[cfg(test)]
    TALLIED.with(|calls| calls.set(calls.get() + result.calls.len()));
    let mut tally = completeness::Tally::default();
    for (index, call) in result.calls.iter().enumerate() {
        let binding = semantic.call(index);
        let call = result.targets.of(call.site);
        match BindingMatch::site(binding, call) {
            Some(true) => tally.bound += 1,
            Some(false) => {
                tally
                    .unproven_bindings
                    .add(BindingMatch::unproven(binding, call));
                tally.bound_before += u64::from(BindingMatch::bound_before(binding, call));
            }
            None => {}
        }
    }
    tally.unproven = tally.unproven_bindings.sum();
    tally
}

/// #1674: the `calls` whose fresh binding names their target (a dispatch call names its trait
/// method), and the others. `semantic` is aligned with them.
pub(super) fn tally_callees(
    calls: usize,
    semantic: &crate::store::McpSemantic,
) -> completeness::Tally {
    #[cfg(test)]
    TALLIED.with(|tallied| tallied.set(tallied.get() + calls));
    let bound = (0..calls)
        .filter(|index| {
            semantic
                .call(*index)
                .is_some_and(crate::store::CallSemantic::names_target)
        })
        .count();
    completeness::Tally {
        bound: bound as u64,
        unproven: (calls - bound) as u64,
        ..Default::default()
    }
}

fn project_incoming(
    result: &crate::store::mcp_read::McpIncomingWithLines,
    semantic: &crate::store::McpSemantic,
    tiers: &Tiers,
    section: completeness::Section,
) -> Result<native::NativeProjection, &'static str> {
    use crate::store::BindingMatch;
    use std::collections::BTreeMap;
    let owner = &result.selected.selected;
    let (documents, refs) = document_table(result.calls.iter().map(|item| &item.source.document))?;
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
    for (index, item) in result.calls.iter().enumerate() {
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
        let tag = BindingMatch::of(bound, result.targets.of(item.site));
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
    let reason = result.has_more.then_some("limit");
    let truncated = reason.is_some();
    let sites = completeness::Sites {
        relation: completeness::Relation::Callers,
        tally: section.tally,
        unmeasured: &result.unmeasured,
        // #1855: no call names a closure, so an empty list says nothing of who runs it.
        more: if crate::closures::is_closure(&owner.declaration) {
            completeness::More::Unnamed
        } else {
            completeness::More::None
        },
        constructor_calls: result.targets.unsearched,
        exported_in_value: result.targets.exported_in_value,
        mostly_uses: result.targets.mostly_uses,
        page: section.page,
        producer_calls: section.producer_calls,
    };
    let warnings = call_warnings(
        semantic,
        (0..result.calls.len()).filter_map(|index| semantic.call(index)),
    );
    let (bases, mut provenance) = intern_bases(&mut callers, provenance.into_values())?;
    label_projected_proofs(&mut provenance, semantic, result.calls.len())?;
    let semantic_status = semantic_status(
        tiers,
        std::iter::once(owner.declaration.document.language.as_str()).chain(
            // #2005: the languages searched, whether or not the page has a call of each.
            LANGUAGES
                .into_iter()
                .zip(&result.scope)
                .filter(|(_, counts)| counts.iter().any(|count| *count > 0))
                .map(|(language, _)| language),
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

#[cfg(test)]
mod incoming_tests;

#[cfg(test)]
mod call_row_tests;
