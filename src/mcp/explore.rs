//! Literal resolution and attempt-local composition of published evidence.
pub(super) mod compact;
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
        // A closed object with no optional fields only needs to give the count.
        if properties
            .as_object()
            .is_some_and(|fields| fields.len() == required.len())
        {
            return json!({"type":"object","additionalProperties":false,
                "properties":properties,"minProperties":required.len()});
        }
        json!({"type":"object","additionalProperties":false,
            "properties":properties,"required":required})
    }
    let uint = json!({"type":"integer","minimum":0,"maximum":9007199254740991_u64});
    let basis = json!({"type":"object","additionalProperties":false,
        "properties":{"indexGeneration":{"type":"string"},"indexRevision":uint},
        "required":["indexGeneration","indexRevision"]});
    let page = object(
        json!({"offset":{"$ref":"#/$defs/UInt"},"nextOffset":{"type":["integer","null"]},
            "total":{"$ref":"#/$defs/UInt"}}),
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
    let reference_tag = json!({"required":["type"],"properties":{"type":{"const":"references"}}});
    let declaration_calls = json!({"anyOf":[
        {"required":["meta"],"properties":{"meta":{"required":["native"],"properties":{
            "native":{"type":"object","required":["kind"],"properties":{"kind":{"const":"calls"}}}
        }}}},
        {"required":["rows"],"properties":{"rows":{"contains":reference_tag}}}
    ]});
    let reference_item = json!({"type":"object","additionalProperties":false,
        "patternProperties":{
            r"^(document|targetDocument)(?![\s\S])":{"$ref":"#/$defs/Document"},
            r"^(provenanceId|revisionId)(?![\s\S])":{"$ref":"#/$defs/Text"}
        },
        "properties":{
            "range":{"$ref":"#/$defs/Range"},
            "targetSyntaxId":{"$ref":"#/$defs/Sid"},
            "ownerSyntaxId":{"anyOf":[{"$ref":"#/$defs/Sid"},{"type":"null"}]},
            "origin":{"enum":["trellisRun","ownerPickup"]},
            "roles":{"type":"array","items":{"enum":super::catalog::REFERENCE_ROLES}},
            "projection":{"type":["object","null"],"required":[
                "currentPin","semanticBasisPin","basisNativeRevisionId","semanticStatus"],"maxProperties":4}
        },
        "required":["document","revisionId","range","targetDocument","targetSyntaxId",
            "ownerSyntaxId","roles","provenanceId","projection"]});
    let reference_proof = json!({"type":"object","additionalProperties":false,"minProperties":9,
    "patternProperties":{r"^(id|producerId|revisionId)(?![\s\S])":{"$ref":"#/$defs/Text"}},
    "properties":{
        "document":{"$ref":"#/$defs/Document"},"contentHash":{"$ref":"#/$defs/Hash"},
        "evidenceKind":{"const":"semanticReference"},
        "freshness":{"enum":["fresh","possiblyStale","stale"]},
        "basis":{"type":"object","required":["producerId","producerVersion","producerHash","artifactHash",
            "language","sourceSetId","revisionId","sourceManifestHash","toolchainHash","configHash",
            "dependencyHash","lookupDependencies"],"maxProperties":12,
            "patternProperties":{"Hash$":{"$ref":"#/$defs/Hash"}},
            "properties":{"lookupDependencies":{"type":"array","items":{"type":"string"}}}},
        "derivedFrom":{"type":"object","additionalProperties":false,"minProperties":3,"properties":{
            "factDigest":{"$ref":"#/$defs/Hash"},
            "provenanceId":{"$ref":"#/$defs/Text"},"recordKind":{"const":"occurrence"}}}
    }});
    let data = object(
        json!({"resolved":{"type":["object","null"]},
            "candidates":{"type":"array","items":{"type":"object"}},
            "sections":{"type":"array",
                "description":"In compact sections, omitted row fields and document or identity key fields take their value from the section's meta.defaults.",
                "items":{"type":"object",
                "properties":{
                    "rows":{"type":"array","items":{"type":"object","if":reference_tag,
                        "then":object(json!({"type":{},"row":{"$ref":"#/$defs/ReferenceItem"}}), &["row"])}},
                    "meta":{"type":"object","properties":{"referenceCoverage":super::catalog::reference_coverage_schema(),
                        "referenceProvenance":{"type":"array","items":reference_proof}}}
                },
                "if":declaration_calls,
                "then":{"required":["aspect","meta"],"properties":{"aspect":{"enum":["callers","callees"]},
                    "meta":{"required":["referenceCoverage","referenceProvenance"]}}},
                "else":{"properties":{"meta":{"properties":{"referenceCoverage":false}}}}}},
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
    let mut failure = defs["Failure"].clone();
    // The inherited failure details have their own wire contract. Keep their
    // object/array boundaries here, rather than repeat their nested DTOs.
    let error_fields = &mut failure["properties"]["error"]["properties"];
    error_fields["attemptedWorkspace"] = json!({"type":"object","required":["kind"]});
    error_fields["diagnostic"] = json!({"type":"object"});
    error_fields["progress"] = json!({"type":["object","null"]});
    let mut pending = Vec::new();
    closure.insert("Failure".into(), failure);
    pending.extend(["Basis", "UInt", "Text", "Hash", "RequestId"].map(str::to_owned));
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
    closure.insert("ReferenceItem".into(), reference_item);
    closure.insert("Sid".into(), defs["SyntaxId"].clone());
    closure.insert(
        "Document".into(),
        json!({"type":"object","required":["path","sourceSetId","language"],
        "maxProperties":3,"patternProperties":{".":{"type":"string","minLength":1}}}),
    );
    closure.insert("Range".into(), defs["Range"].clone());
    let failure = closure.get_mut("Failure").expect("failure schema");
    let error = &mut failure["properties"]["error"]["properties"];
    error["code"]["enum"]
        .as_array_mut()
        .expect("failure codes")
        .push(json!("unsupported_target"));
    error["acceptedKinds"] = json!({"const":KINDS});
    error["attemptedKind"] = json!({"enum":KINDS});
    error["candidates"] = json!({"type":"array","maxItems":lookup_failure::SUGGESTIONS,
        "items":{"type":"object","required":["kind","target"]}});
    error["alternative"] = json!({"type":"object","required":["kind","target"]});
    error["tool"] = json!({"enum":["trellis_rules_check","trellis_rules_explain"]});
    json!({"name":NAME,
        "description":"Explore an indexed target or Rust path. Full detail adds native proofs. `offset` needs one aspect. Callers/callees page calls then producer references.",
        "inputSchema":input,"outputSchema":{"type":"object","$defs":closure,
            "oneOf":[success,{"$ref":"#/$defs/Failure"}]},
        "annotations":{"destructiveHint":false,"idempotentHint":true,
            "openWorldHint":false,"readOnlyHint":true}})
}
