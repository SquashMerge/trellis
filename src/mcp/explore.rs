//! Literal resolution and attempt-local composition of published evidence.
mod compact;
mod lookup_failure;
mod project;
mod read;

use serde_json::{Value, json};

pub const NAME: &str = "trellis_explore";
pub const KINDS: [&str; 6] = ["symbol", "file", "directory", "endpoint", "layer", "app"];
pub(super) const DETAILS: [&str; 2] = ["compact", "full"];
/// Configured dependency rows one rules section may enumerate before it fails
/// `bounded_work`. Each layer with apps contributes one context per app, so a pair of
/// shared layers yields a product.
pub const DEPENDENCY_ROWS: usize = 100_000;
pub const ASPECTS: [&str; 7] = [
    "declaration",
    "callers",
    "callees",
    "references",
    "rules",
    "endpoints",
    "source",
];
#[cfg(feature = "test-support")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Captured,
    Resolved,
    Materialized,
}
#[cfg(feature = "test-support")]
pub type TestHook = std::sync::Arc<dyn Fn(Stage) + Send + Sync>;

pub(super) fn reader<'a>(
    cx: super::readers::ReadCx<'a>,
    args: &'a serde_json::Map<String, Value>,
    #[cfg(feature = "test-support")] hook: Option<&'a TestHook>,
) -> Option<super::EvidenceToolRead<'a>> {
    Some(Box::new(move |runtime, response, sampled, _| {
        let mut check = || {
            anyhow::ensure!(
                !cx.cancel.load(std::sync::atomic::Ordering::Acquire)
                    && runtime.mcp_clock_now() < cx.deadline,
                "deadline_exceeded: explore read"
            );
            Ok(())
        };
        check()?;
        let pin = response.selected_pin(None)?;
        anyhow::ensure!(
            super::validated_expected_basis(args).is_none_or(|expected| expected == pin),
            "revision conflict: expected basis differs from admitted head"
        );
        let answer = match read::attempt(
            cx,
            args,
            runtime,
            response,
            sampled,
            pin,
            &mut check,
            #[cfg(feature = "test-support")]
            hook,
        ) {
            Ok(answer) => answer,
            Err(error)
                if error
                    .downcast_ref::<crate::http::architecture::ArchitectureBuilding>()
                    .is_some()
                    || crate::store::cli_read_retryable_contention(&error) =>
            {
                return Err(error);
            }
            Err(error) => {
                let failure = super::architecture::failure(cx.id, &error);
                if matches!(
                    failure["error"]["code"].as_str(),
                    Some("invalid_rules" | "rules_not_found" | "bounded_work")
                ) {
                    failure
                } else {
                    return Err(error);
                }
            }
        };
        check()?;
        Ok(answer)
    }))
}

pub fn applicable(kind: &str, aspect: &str, handler: bool) -> bool {
    match aspect {
        "declaration" | "rules" | "endpoints" => true,
        "callers" => matches!(kind, "symbol" | "endpoint"),
        "callees" => kind == "symbol" || (kind == "endpoint" && handler),
        "references" => matches!(kind, "file" | "directory" | "layer" | "app"),
        "source" => matches!(kind, "symbol" | "file") || (kind == "endpoint" && handler),
        _ => false,
    }
}

pub fn defaults(kind: &str, callable: bool) -> &'static [&'static str] {
    match kind {
        "symbol" if callable => &["declaration", "callers", "callees"],
        "symbol" => &["declaration"],
        "file" | "directory" => &["declaration", "references", "rules"],
        "endpoint" => &["endpoints"],
        "layer" | "app" => &["rules"],
        _ => &[],
    }
}

/// The full schema describes the outer wire objects and the producer-reference additions.
/// The amendment specifies the inherited DTOs and the other tagged runtime rows.
pub fn entry() -> Value {
    fn object(properties: Value, required: &[&str]) -> Value {
        json!({"type":"object","additionalProperties":false,
            "properties":properties,"required":required})
    }
    let uint = json!({"type":"integer","minimum":0,"maximum":9007199254740991_u64});
    let basis = object(
        json!({"indexGeneration":{"type":"string"},"indexRevision":uint}),
        &["indexGeneration", "indexRevision"],
    );
    let page = object(
        json!({"offset":uint,"nextOffset":{"type":["integer","null"]},"total":uint}),
        &["offset", "nextOffset", "total"],
    );
    let mut input = object(
        json!({"schemaVersion":{"const":1},"target":{"type":"string","minLength":1},
            "workspace":{"type":"string"},"kind":{"enum":KINDS},
            "aspects":{"type":"array","minItems":1,"uniqueItems":true,"items":{"enum":ASPECTS}},
            "paths":{"type":"array","items":{"type":"string"}},
            "detail":{"type":"string","enum":DETAILS,"default":"compact"},
            "limit":{"type":"integer","minimum":1,"maximum":50},
            "offset":uint,"expectedBasis":basis}),
        &["schemaVersion", "target"],
    );
    input["if"] = json!({"required":["offset"]});
    input["then"] = json!({"required":["aspects"],"properties":{"aspects":{"maxItems":1}}});
    // As for the other Explore rows, the inherited document, range, basis and
    // projection DTOs are described by the contract. Close the added fields
    // without repeating those nested schemas in the bounded Explore catalog.
    let reference_item = json!({"type":"object","additionalProperties":false,
        "properties":{
            "ownerSyntaxId":{"type":["string","null"]},
            "origin":{"enum":["trellisRun","ownerPickup"]},
            "projection":{"type":["object","null"]},
            "roles":{"type":"array","items":{"enum":super::catalog::REFERENCE_ROLES}}
        },
        "patternProperties":{
            r"^(document|range|targetDocument)(?![\s\S])":{"type":"object"},
            r"^(revisionId|targetSyntaxId|provenanceId)(?![\s\S])":{"type":"string"}
        },
        "required":["document","revisionId","range","targetDocument","targetSyntaxId",
            "ownerSyntaxId","roles","provenanceId","projection"]});
    let reference_proof = json!({"type":"object","additionalProperties":false,
        "properties":{"evidenceKind":{"const":"semanticReference"},
            "freshness":{"enum":["fresh","possiblyStale","stale"]}},
        "patternProperties":{
            r"^(id|contentHash|producerId|revisionId)(?![\s\S])":{"type":"string"},
            r"^(basis|derivedFrom|document)(?![\s\S])":{"type":"object"}
        },
        "required":["id","basis","contentHash","derivedFrom","evidenceKind","freshness"]});
    let data = object(
        json!({"resolved":{"type":["object","null"]},
            "candidates":{"type":"array","items":{"type":"object"}},
            "sections":{"type":"array","items":{"type":"object","properties":{
                "rows":{"type":"array","items":{"type":"object","if":{"required":["type"],
                    "properties":{"type":{"const":"references"}}},"then":{"additionalProperties":false,
                    "properties":{"type":{},"row":reference_item},"required":["row"]}}},
                "meta":{"type":"object","properties":{
                    "referenceCoverage":object(
                        json!({"gapDocuments":{"$ref":"#/$defs/UInt",
                            "description":"Documents still uncovered for this reference relation."}}),
                        &["gapDocuments"]),
                    "referenceProvenance":{"type":"array","items":reference_proof}
                }}
            }},
                "description":"Compact rows, documents and identities inherit omitted fields from meta.defaults."},
            "omitted":{"type":"array","items":{"type":"object"}},"page":page}),
        &["resolved", "candidates", "sections", "omitted", "page"],
    );
    let success = object(
        json!({"schemaVersion":{"const":1},"requestId":{},"workspace":{"type":"string"},
            "catchingUp":{"type":"boolean"},"basis":{"$ref":"#/$defs/Basis"},"data":data,
            "warnings":{"type":"array"},"semanticStatus":{"type":"array"},
            "partial":{"type":"boolean"},"truncated":{"type":"boolean"},
            "truncationReason":{"type":["string","null"]}}),
        &[
            "schemaVersion",
            "requestId",
            "workspace",
            "catchingUp",
            "basis",
            "data",
            "warnings",
            "semanticStatus",
            "partial",
            "truncated",
            "truncationReason",
        ],
    );
    // Reuse the architecture tools' typed failure envelope and add Explore lookup guidance.
    let rules_check = super::architecture::entries()
        .into_iter()
        .find(|entry| entry["name"] == "trellis_rules_check")
        .expect("rules check entry");
    let defs = &rules_check["outputSchema"]["$defs"];
    let mut closure = serde_json::Map::new();
    let mut pending = vec!["Failure".to_owned()];
    while let Some(name) = pending.pop() {
        if closure.contains_key(&name) {
            continue;
        }
        let definition = defs[&name].clone();
        let text = definition.to_string();
        pending.extend(
            text.match_indices("#/$defs/")
                .map(|(at, prefix)| &text[at + prefix.len()..])
                .map(|rest| rest[..rest.find('"').unwrap_or(rest.len())].to_owned()),
        );
        closure.insert(name, definition);
    }
    let failure = closure.get_mut("Failure").expect("failure schema");
    let error = &mut failure["properties"]["error"]["properties"];
    error["code"]["enum"]
        .as_array_mut()
        .expect("failure codes")
        .push(json!("unsupported_target"));
    let selector = |kinds: &[&str]| {
        object(
            json!({"kind":{"enum":kinds},"target":{"type":"string","minLength":1}}),
            &["kind", "target"],
        )
    };
    error["acceptedKinds"] = json!({"const":KINDS});
    error["attemptedKind"] = json!({"enum":KINDS});
    error["candidates"] = json!({"type":"array","maxItems":lookup_failure::SUGGESTIONS,
        "items":selector(&["symbol","file","layer"])});
    error["alternative"] = selector(&["directory"]);
    error["tool"] = json!({"enum":["trellis_rules_check","trellis_rules_explain"]});
    json!({"name":NAME,
        "description":"Resolve an indexed target (or Rust path `a::b::f`). `detail:\"full\"` adds native proofs. Ambiguity returns candidates; `offset` needs one aspect. Callers/callees page calls then producer references. A `callerLookupKey` is a target.",
        "inputSchema":input,"outputSchema":{"type":"object","$defs":closure,
            "oneOf":[success,{"$ref":"#/$defs/Failure"}]},
        "annotations":{"destructiveHint":false,"idempotentHint":true,
            "openWorldHint":false,"readOnlyHint":true}})
}
