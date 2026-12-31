//! `trellis_search` (#1744): names and ranked meaning in one tool, whose hits Explore takes.
use super::projection::targets::{self, Evidence, ExactRows, RankedRows};
use super::readers::ReadCx;
use super::search::{self, RankedQuery};
use super::{EvidenceToolRead, app_files, tools, validated_expected_basis, wire};
use crate::search_rank::SearchRole;
use serde_json::{Map, Value, json};

pub const NAME: &str = "trellis_search";
pub(super) const MODES: [&str; 3] = ["auto", "name", "meaning"];
pub(super) const QUERY_BYTES: usize = 1024;

/// A malformed `app`: #851's message, naming the call that lists the apps.
pub(super) const APP_FIELD: &str = "`app` must be an app name or manifest path of 1 to 4096 bytes, as trellis_explore {target:\".\",kind:\"workspace\",aspects:[\"declaration\"]} lists them";

/// The call's `match`, `auto` when absent.
pub(super) fn mode(args: &Map<String, Value>) -> Option<&'static str> {
    match args.get("match") {
        None => Some("auto"),
        Some(value) => MODES.into_iter().find(|mode| value == mode),
    }
}

/// The query to embed before the read, for the modes that can rank by meaning.
pub(super) fn ranked_text(args: &Map<String, Value>) -> Option<&str> {
    (mode(args) != Some("name"))
        .then(|| args.get("query")?.as_str())
        .flatten()
}

/// With at most this many exact matches in the page, each shows its first lines (#2103).
const CODE_HITS: usize = 3;

/// The bytes of JSON text that each hit's `code` may take in a page of `hits`.
fn code_bytes(hits: usize) -> usize {
    if hits == 1 { 600 } else { 200 }
}

/// Whether an `auto` query is one name: declarations with exactly that name, if there are any,
/// are then the whole answer (#2103).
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
            Err(envelope) => return Ok(envelope),
        };
        let files = files.as_deref();
        let unmeasured;
        let exact = if mode == "auto" && is_name(query) {
            Some(response.mcp_exact_names(query, limit, role, files, pin, &mut check)?)
        } else {
            None
        };
        let stopped = exact.as_ref().map(|exact| exact.stopped);
        let (found, evidence) = if mode == "name" {
            let found = response.mcp_find_with_lines_in(query, limit, Some(pin), files)?;
            unmeasured = response.mcp_find_unmeasured(query, files, &mut check)?;
            (found, Evidence::Name(&unmeasured))
        } else if let Some(exact) = exact.filter(|exact| !exact.keys.is_empty()) {
            let mut found = response.mcp_target_hydrate(&exact.keys, pin, &mut check)?;
            found.has_more = exact.more || exact.stopped;
            let hits = found.symbols.len();
            let code = if hits <= CODE_HITS {
                response.mcp_first_lines(&found, code_bytes(hits), &mut check)?
            } else {
                Vec::new()
            };
            let rows = ExactRows {
                more: exact.more,
                stopped: exact.stopped,
                code,
            };
            (found, Evidence::Exact(rows))
        } else {
            let ranked = RankedQuery {
                prepared: prepared.expect("query prepared before admission"),
                query,
                role,
                files,
                pin,
            };
            let (mut ranked, index) =
                match search::ranked_query(id, runtime, response, ranked, &mut check)? {
                    Ok(ranked) => ranked,
                    Err(envelope) => return Ok(envelope),
                };
            let has_more = ranked.hits.len() > limit || stopped == Some(true);
            ranked.hits.truncate(limit);
            let (keys, matched_by): (Vec<_>, Vec<_>) = ranked
                .hits
                .into_iter()
                .map(|hit| {
                    let arms = search::arms(&hit);
                    (hit.key, arms)
                })
                .unzip();
            let mut found = response.mcp_target_hydrate(&keys, pin, &mut check)?;
            found.has_more = has_more;
            let rows = RankedRows {
                index,
                matched_by,
                exact_name: stopped.map(|stopped| if stopped { "unknown" } else { "none" }),
            };
            (found, Evidence::Ranked(rows))
        };
        let mut keyed = response.mcp_keys_are_unique(&found, &mut check)?;
        for (keyed, symbol) in keyed.iter_mut().zip(&found.symbols) {
            // Explore reads such a key as a module path too, which can name something else.
            let key = symbol.source.stable_lookup_key.as_deref();
            *keyed &= key.is_some_and(|key| super::explore::rust_module_path(key).is_none());
        }
        let page = targets::Page {
            mode,
            found,
            keyed,
            evidence,
        };
        let tiers = response.mcp_language_tiers()?;
        targets::page(id, &page, &tiers, root, sampled, modern)
            .map_err(|error| anyhow::anyhow!(error))
            .map(|envelope| envelope.unwrap_or_else(|| tools::failure(id, "range_too_large")))
    }))
}

/// The catalog entry, with the search definitions its answers use.
pub fn entry() -> Value {
    let object = |properties: Value, required: &[&str]| {
        json!({"type":"object","additionalProperties":false,
            "properties":properties,"required":required})
    };
    let shared = super::catalog::definitions();
    let mut defs =
        super::catalog::definition_closure(&shared, ["Failure", "Kind", "Path", "Warning"]);
    super::catalog::add_startup_progress(&mut defs);
    let input_basis = json!({"$ref":"#/$defs/Basis","type":"object"});
    let mut input = object(
        json!({"schemaVersion":{"const":1},
            "query":{"type":"string","minLength":1,"maxLength":QUERY_BYTES,
                "description":"1024 bytes; name: 256."},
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
    let symbol_kind = json!({"$ref":"#/$defs/Kind"});
    let role = json!({"enum":["production","test"]});
    let path = json!({"$ref":"#/$defs/Path"});
    // An ordered, nonempty subset: what matched, never proof of relevance.
    let matched_by = json!({"type":"array","minItems":1,"maxItems":2,"uniqueItems":true,
        "items":{"enum":["lexical","vector"]}});
    let mut hit = object(
        json!({"target":{"type":"string","minLength":1},
            "label":{"type":"string","minLength":1},"name":{"$ref":"#/$defs/TextOrNull"},
            "symbolKind":symbol_kind,"role":role,"path":path,
            "line":{"type":["integer","null"],"minimum":1},
            "endLine":{"type":"integer","minimum":1},"code":{"type":"string","minLength":1},
            "codeCut":{"const":true},"matchedBy":matched_by}),
        &["target", "line"],
    );
    hit["description"] = json!(
        "A `symbolKind` or `role` left out is in `defaults`. Without `path` or `name`, `target` is a lookup key that starts with the path and ends with the name."
    );
    defs.insert("Hit".into(), hit);
    let mut data = object(
        json!({"match":{"enum":MODES},"note":{"type":"string"},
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
                json!({"status":{"enum":["all","more","none","unknown"]}}),
                &["status"]),
            "defaults":object(json!({"symbolKind":symbol_kind,"role":role}), &[])}),
        &["match", "note", "hits"],
    );
    data["if"] = json!({"properties":{"match":{"const":"name"}}});
    // Only an exact match shows code, and only a ranked hit has what matched it.
    data["then"] = json!({"required":["completeness"],
        "properties":{"searchIndex":false,"exactName":false,
            "hits":{"items":{"properties":{
                "matchedBy":false,"code":false,"endLine":false,"codeCut":false}}}}});
    // An answer that isn't ranked has exact matches: only `auto` has one, and its `exactName`
    // isn't `none`.
    data["else"] = json!({"properties":{"completeness":false},
        "if":{"required":["searchIndex"]},
        "then":{"if":{"required":["exactName"]},"then":{"properties":{"match":{"const":"auto"}}},
            "properties":{
                "exactName":{"properties":{"status":{"enum":["none","unknown"]}}},
                "hits":{"items":{"required":["matchedBy"],
                    "properties":{"code":false,"endLine":false,"codeCut":false}}}}},
        "else":{"required":["exactName"],"properties":{"match":{"const":"auto"},
            "exactName":{"properties":{"status":{"enum":["all","more","unknown"]}}},
            "hits":{"items":{"properties":{"matchedBy":false}}}}}});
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
        "description":"Find declarations. `auto`: an exact name, else by meaning. `name`: name/ID substring, no `role`. Pass `target` to trellis_explore as `kind:\"symbol\"`.",
        "inputSchema":input,"outputSchema":{"type":"object","$defs":defs,
            "oneOf":[success,{"$ref":"#/$defs/Failure"}]},
        "annotations":{"destructiveHint":false,"idempotentHint":true,
            "openWorldHint":false,"readOnlyHint":true}})
}
