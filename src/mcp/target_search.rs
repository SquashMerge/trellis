//! `trellis_search` (#1744): names and ranked meaning in one tool, whose hits Explore takes.
use super::projection::targets::{self, Evidence, ExactTier};
use super::readers::ReadCx;
use super::search::{self, RankedQuery};
use super::{EvidenceToolRead, app_files, tools, validated_expected_basis, wire};
use crate::search_rank::SearchRole;
use crate::search_vocab::SearchCandidateKey;
use serde_json::{Map, Value, json};

pub const NAME: &str = "trellis_search";
pub(super) const MODES: [&str; 3] = ["auto", "name", "meaning"];
pub(super) const QUERY_BYTES: usize = 1024;

/// An unknown and a malformed `app`: #851's messages, naming the call that lists the apps in
/// the set that serves this tool.
const UNKNOWN_APP: &str = "No app of this checkout has that name or manifest path; trellis_explore {target:\".\",kind:\"workspace\",aspects:[\"declaration\"]} lists them";
pub(super) const APP_FIELD: &str = "`app` must be an app name or manifest path of 1 to 4096 bytes, as trellis_explore {target:\".\",kind:\"workspace\",aspects:[\"declaration\"]} lists them";

/// The call's `match`, `auto` when absent.
pub(super) fn mode(args: &Map<String, Value>) -> Option<&'static str> {
    match args.get("match") {
        None => Some("auto"),
        Some(value) => MODES.into_iter().find(|mode| value == mode),
    }
}

/// The query to embed before the read, for the modes that rank by meaning.
pub(super) fn ranked_text(args: &Map<String, Value>) -> Option<&str> {
    (mode(args) != Some("name"))
        .then(|| args.get("query")?.as_str())
        .flatten()
}

/// Whether an `auto` query is one name: the exact-name tier then starts the page.
fn is_name(query: &str) -> bool {
    query.len() <= tools::FIND_QUERY_BYTES && !query.contains(char::is_whitespace)
}

pub(super) fn reader<'a>(
    cx: ReadCx<'a>,
    args: &'a Map<String, Value>,
) -> Option<EvidenceToolRead<'a>> {
    let ReadCx {
        id,
        root,
        modern,
        deadline,
        cancel,
        ..
    } = cx;
    let mode = mode(args).expect("validated match");
    let query = args["query"].as_str().expect("validated query");
    let limit = args.get("limit").map_or(search::DEFAULT_LIMIT, |value| {
        wire::uint(value).expect("validated limit") as usize
    });
    let role = args.get("role").map_or(SearchRole::Any, |value| {
        serde_json::from_value(value.clone()).expect("validated role")
    });
    let app = args.get("app").and_then(Value::as_str);
    let expected = validated_expected_basis(args);
    Some(Box::new(move |runtime, response, sampled, prepared| {
        let mut check = || {
            anyhow::ensure!(
                !cancel.load(std::sync::atomic::Ordering::Acquire)
                    && runtime.mcp_clock_now() < deadline,
                "deadline_exceeded: MCP search deadline"
            );
            Ok(())
        };
        check()?;
        let pin = response.selected_pin(None)?;
        anyhow::ensure!(
            expected.is_none_or(|expected| expected == pin),
            "revision conflict: expected basis differs from admitted head"
        );
        let files = match app_files(runtime, response, id, app, &mut check)? {
            Ok(files) => files,
            Err(mut envelope) => {
                if envelope["error"]["code"] == "not_found" {
                    envelope["error"]["message"] = json!(UNKNOWN_APP);
                }
                return Ok(envelope);
            }
        };
        let files = files.as_deref();
        let unmeasured;
        let page = if mode == "name" {
            let found = response.mcp_find_with_lines_in(query, limit, Some(pin), files)?;
            unmeasured = response.mcp_find_unmeasured(query, files, &mut check)?;
            targets::Page {
                mode,
                matched_by: vec![vec!["name"]; found.symbols.len()],
                found,
                evidence: Evidence::Name(&unmeasured),
            }
        } else {
            let exact = if mode == "auto" && is_name(query) {
                Some(response.mcp_exact_names(query, limit, role, files, pin, &mut check)?)
            } else {
                None
            };
            let ranked = RankedQuery {
                prepared: prepared.expect("query prepared before admission"),
                query,
                role,
                files,
                pin,
            };
            let (ranked, index) =
                match search::ranked_query(id, runtime, response, ranked, &mut check)? {
                    Ok(ranked) => ranked,
                    Err(envelope) => return Ok(envelope),
                };
            let tier = exact.as_ref().map(|exact| ExactTier {
                rows: exact.keys.len(),
                more: exact.more,
                stopped: exact.stopped,
            });
            let mut rows: Vec<(SearchCandidateKey, Vec<&'static str>)> = exact
                .into_iter()
                .flat_map(|exact| exact.keys)
                .map(|key| (key, vec!["name"]))
                .collect();
            let mut has_more = tier.is_some_and(|tier| tier.more || tier.stopped);
            for hit in ranked.hits {
                let arms = search::arms(&hit);
                if let Some((_, matched_by)) = rows.iter_mut().find(|(key, _)| *key == hit.key) {
                    matched_by.extend(arms);
                } else if rows.len() < limit {
                    rows.push((hit.key, arms));
                } else {
                    has_more = true;
                }
            }
            let (keys, matched_by): (Vec<_>, Vec<_>) = rows.into_iter().unzip();
            let mut found = response.mcp_target_hydrate(&keys, pin, &mut check)?;
            found.has_more = has_more;
            targets::Page {
                mode,
                found,
                matched_by,
                evidence: Evidence::Ranked(index, tier),
            }
        };
        let tiers = response.mcp_language_tiers()?;
        targets::page(id, &page, &tiers, root, sampled, modern)
            .map_err(|error| anyhow::anyhow!(error))
            .map(|envelope| envelope.unwrap_or_else(|| tools::failure(id, "range_too_large")))
    }))
}

/// The catalog entry, with the `trellis_search_symbols` definitions its answers share.
pub fn entry() -> Value {
    let object = |properties: Value, required: &[&str]| {
        json!({"type":"object","additionalProperties":false,
            "properties":properties,"required":required})
    };
    let shared = super::catalog::authored()
        .into_iter()
        .find(|entry| entry["name"] == "trellis_search_symbols")
        .expect("search symbols entry");
    let shared = shared["outputSchema"]["$defs"]
        .as_object()
        .expect("search symbols definitions");
    let mut defs = super::catalog::definition_closure(
        shared,
        ["Failure", "Kind", "Path", "SyntaxId", "Warning"],
    );
    let input_basis = json!({"$ref":"#/$defs/Basis"});
    let mut input = object(
        json!({"schemaVersion":{"const":1},
            "query":{"type":"string","minLength":1,"maxLength":QUERY_BYTES,
                "description":"1024 bytes; 256 for name."},
            "workspace":{"type":"string","maxLength":4096},
            "match":{"enum":MODES,"default":"auto"},
            "role":{"enum":["any","production","test"]},
            "app":{"type":"string","minLength":1,"maxLength":4096},
            "limit":{"type":"integer","minimum":1,"maximum":50,"default":search::DEFAULT_LIMIT,
                "description":"At most 50."},
            "expectedBasis":input_basis}),
        &["schemaVersion", "query"],
    );
    input["$defs"] = json!({"Basis":defs["Basis"],"UInt":defs["UInt"]});
    input["if"] = json!({"required":["match"],"properties":{"match":{"const":"name"}}});
    input["then"] = json!({"not":{"required":["role"]},
        "properties":{"query":{"maxLength":tools::FIND_QUERY_BYTES}}});

    let uint = json!({"$ref":"#/$defs/UInt"});
    let kind = json!({"const":"symbol"});
    let symbol_kind = json!({"$ref":"#/$defs/Kind"});
    let role = json!({"enum":["production","test"]});
    let path = json!({"$ref":"#/$defs/Path"});
    // An ordered, nonempty subset: what matched, never proof of relevance.
    let matched_by = json!({"type":"array","minItems":1,"maxItems":3,"uniqueItems":true,
        "items":{"enum":["name","lexical","vector"]}});
    let mut hit = object(
        json!({"kind":kind,"target":{"$ref":"#/$defs/SyntaxId"},
            "label":{"type":"string","minLength":1},"name":{"$ref":"#/$defs/TextOrNull"},
            "symbolKind":symbol_kind,"role":role,"path":path,
            "line":{"type":["integer","null"],"minimum":1},
            "rank":{"type":"integer","minimum":1,"maximum":50},"matchedBy":matched_by}),
        &["target", "name", "line", "rank"],
    );
    hit["description"] =
        json!("A field a hit leaves out, except `label`, has its value in `defaults`.");
    defs.insert("Hit".into(), hit);
    let mut data = object(
        json!({"match":{"enum":MODES},
            "hits":{"type":"array","maxItems":50,"items":{"$ref":"#/$defs/Hit"}},
            "completeness":object(
                json!({"status":{"enum":["complete","partial"]},"truncated":{"type":"boolean"},
                    "gapDocuments":uint,
                    "gaps":{"type":"array","maxItems":3,
                        "items":object(json!({"path":path,"line":uint}), &["path", "line"])},
                    "limits":{"const":["procMacros"]},"note":{"type":"string"}}),
                &["status", "truncated", "gapDocuments", "gaps", "limits", "note"]),
            "searchIndex":object(
                json!({"state":shared["SearchIndexStatus"]["properties"]["state"],
                    "declarations":uint,"embedded":uint,
                    "lexical":shared["SearchIndexStatus"]["properties"]["lexical"],
                    "unavailableReason":
                        shared["SearchIndexStatus"]["properties"]["unavailableReason"]}),
                &["state", "declarations", "embedded", "lexical", "unavailableReason"]),
            "exactName":object(
                json!({"status":{"enum":["all","more","unknown"]},"note":{"type":"string"}}),
                &["status", "note"]),
            "defaults":object(
                json!({"kind":kind,"symbolKind":symbol_kind,"role":role,"path":path,
                    "matchedBy":matched_by}),
                &[])}),
        &["match", "hits"],
    );
    data["if"] = json!({"properties":{"match":{"const":"name"}}});
    data["then"] = json!({"required":["completeness"],
        "properties":{"searchIndex":false,"exactName":false}});
    data["else"] = json!({"required":["searchIndex"],"properties":{"completeness":false}});
    let success = object(
        json!({"schemaVersion":{"const":1},"requestId":{"$ref":"#/$defs/RequestId"},
            "workspace":{"type":"string"},"catchingUp":{"type":"boolean"},
            "evidenceBasis":{"$ref":"#/$defs/Basis"},"data":data,
            "warnings":{"type":"array","items":{"$ref":"#/$defs/Warning"}},
            "partial":{"type":"boolean"},"truncated":{"type":"boolean"},
            "truncationReason":{"enum":["response_bytes","limit",null]}}),
        &[
            "schemaVersion",
            "requestId",
            "workspace",
            "catchingUp",
            "evidenceBasis",
            "data",
            "warnings",
            "partial",
            "truncated",
            "truncationReason",
        ],
    );
    json!({"name":NAME,
        "description":"Find declarations. `auto`: exact names, then meaning. `name`: name or ID substring, no `role`. Pass a hit's `target` to trellis_explore; fields it omits are in `defaults`.",
        "inputSchema":input,"outputSchema":{"type":"object","$defs":defs,
            "oneOf":[success,{"$ref":"#/$defs/Failure"}]},
        "annotations":{"destructiveHint":false,"idempotentHint":true,
            "openWorldHint":false,"readOnlyHint":true}})
}
