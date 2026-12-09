//! Literal resolution and attempt-local composition of published evidence.
mod project;
mod read;

use serde_json::{Value, json};

pub const NAME: &str = "trellis_explore";
pub const KINDS: [&str; 6] = ["symbol", "file", "directory", "endpoint", "layer", "app"];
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
                    Some(
                        "invalid_rules"
                            | "rules_not_found"
                            | "bounded_work"
                            | "missing_layer"
                            | "missing_app"
                    )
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

/// The advertisement deliberately describes only the closed outer wire objects.
/// The amendment specifies the inherited DTOs and the finite tagged runtime rows.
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
            "limit":{"type":"integer","minimum":1,"maximum":50},
            "offset":uint,"expectedBasis":basis}),
        &["schemaVersion", "target"],
    );
    input["if"] = json!({"required":["offset"]});
    input["then"] = json!({"required":["aspects"],"properties":{"aspects":{"maxItems":1}}});
    let data = object(
        json!({"resolved":{"type":["object","null"]},
            "candidates":{"type":"array","items":{"type":"object"}},
            "sections":{"type":"array","items":{"type":"object"}},
            "omitted":{"type":"array","items":{"type":"object"}},"page":page}),
        &["resolved", "candidates", "sections", "omitted", "page"],
    );
    let success = object(
        json!({"schemaVersion":{"const":1},"requestId":{},"workspace":{"type":"string"},
            "catchingUp":{"type":"boolean"},"basis":basis,"data":data,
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
    let error = json!({
        "type":"object","required":["code","message","retryable"],
        "properties":{"code":{"type":"string"},"message":{"type":"string"},
            "retryable":{"type":"boolean"},"currentBasis":basis,
            "currentContentHash":{"type":"string"}}
    });
    let failure = object(
        json!({"schemaVersion":{"const":1},"requestId":{},"workspace":{"type":"string"},
            "catchingUp":{"type":"boolean"},"error":error}),
        &["schemaVersion", "requestId", "error"],
    );
    json!({"name":NAME,
        "description":"Resolve one literal indexed target, then read sections without lookup chaining. No prose or ranking. Defaults depend on kind. Section rows reuse declaration/call/reference/rule/endpoint/source DTOs; metadata retains proof, freshness, counts and limitations. Sections page independently; offset requires one explicit aspect. Ambiguity returns candidates only. See the explore wire contract for tagged rows, applicability and omissions.",
        "inputSchema":input,"outputSchema":{"type":"object","oneOf":[success,failure]},
        "annotations":{"destructiveHint":false,"idempotentHint":true,
            "openWorldHint":false,"readOnlyHint":true}})
}
