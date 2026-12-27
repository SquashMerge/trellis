#![cfg(feature = "test-support")]
//! #1852: what a compact Explore section says, compared whole with full detail. Each full row
//! and the full metadata are first given the differences the contract names, and nothing else:
//! a field that a compact answer drops or changes for any other reason is a difference here.
use crate::explore_catalog::{expanded_rows, typed_rows};
use serde_json::{Map, Value, json};

/// Compare a compact section with the full one of the same call.
pub(super) fn same_section(short: &Value, whole: &Value) {
    let found = differences(short, whole);
    assert!(found.is_empty(), "{}\n{short}", found.join("\n"));
}

fn differences(short: &Value, whole: &Value) -> Vec<String> {
    let whole = &without_importers_rows(short, whole);
    // Languages without files have no row of their own (#1941).
    let rows: Vec<_> = whole["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| !without_files(row))
        .collect();
    let mut sets = Vec::new();
    source_sets(&whole["rows"], &mut sets);
    // A full call row has its document in the section's table.
    source_sets(&whole["meta"]["native"]["documents"], &mut sets);
    let defaults = &short["meta"]["defaults"];
    let one_set = sets.len() == 1;
    let shared: Vec<_> = QUIET
        .iter()
        .map(|(field, _)| *field)
        .filter(|field| defaults.get(*field).is_some())
        .collect();
    let mut found = Vec::new();
    if one_set && defaults.get("sourceSetId").is_some() {
        found.push("a page of one source set names it".to_owned());
    }
    for (index, (row, detail)) in expanded_rows(short).iter().zip(&rows).enumerate() {
        let tag = row["type"].as_str().unwrap();
        assert_eq!(row["type"], detail["type"], "row {index}: {row}");
        let (row, detail) = (&row["row"], &detail["row"]);
        let expected = expected_row(tag, row, detail, whole);
        // These rows keep the source set of their keys.
        let check = Check {
            shared: shared.clone(),
            one_set: one_set
                && !["references", "language", "app", "workspace_status"].contains(&tag),
        };
        check.compare(row, &expected, &format!("{tag} {index}"), &mut found);
    }
    let expected = expected_meta(short, whole);
    // The rule is about the rows' keys only.
    let check = Check {
        shared: Vec::new(),
        one_set: false,
    };
    check.compare(&short["meta"], &expected, "meta", &mut found);
    warnings(short, whole, &mut found);
    for field in ["aspect", "page"] {
        // A byte cut can take more of the shorter rows.
        if field == "aspect" || typed_rows(short).len() == rows.len() {
            check.compare(&short[field], &whole[field], field, &mut found);
        }
    }
    found
}

/// A module or package row of what the importing files use, which only full detail has (#1957).
pub(super) fn importers_row(row: &Value) -> bool {
    ["reference_module", "reference_external_package"].contains(&row["type"].as_str().unwrap())
        && row["row"]["view"] == "in"
}

/// #1957: the full section without those rows, with what the compact header says of them, and
/// the number of importing files, computed from its rows. A full page that is cut can't give
/// the counts, so the compact ones are taken as they are.
fn without_importers_rows(short: &Value, whole: &Value) -> Value {
    let mut whole = whole.clone();
    if whole["aspect"] != "references" {
        return whole;
    }
    let rows = whole["rows"].as_array().unwrap().clone();
    // Both details count positions in the full list, the rows left out included.
    let after = short["page"]["nextOffset"]
        .as_u64()
        .map_or(rows.len(), |next| next as usize)
        .min(rows.len());
    let after = rows[..after]
        .iter()
        .filter(|row| !importers_row(row))
        .count();
    let (dropped, mut kept): (Vec<_>, Vec<_>) = rows.into_iter().partition(importers_row);
    // The first row of the view has its status (#1790).
    if let Some(list) = dropped.iter().find_map(|row| row["row"].get("list"))
        && let Some(first) = kept.iter_mut().find(|row| row["row"]["view"] == "in")
    {
        first["row"]["list"] = list.clone();
    }
    let header = &short["meta"]["references"]["in"];
    let mut left_out = Map::new();
    for (field, tag) in [
        ("modules", "reference_module"),
        ("externalPackages", "reference_external_package"),
    ] {
        let count = dropped.iter().filter(|row| row["type"] == tag).count();
        if count > 0 {
            left_out.insert(field.to_owned(), json!(count));
        }
    }
    let complete = whole["page"]["offset"] == 0 && whole["page"]["nextOffset"].is_null();
    let (files, left_out) = if complete {
        let files = json!({"total":importing(&kept),"omitted":importing(&kept[after..])});
        (files, Value::Object(left_out))
    } else {
        (header["files"].clone(), header["fullDetailOnly"].clone())
    };
    whole["meta"]["references"]["in"]["files"] = files;
    whole["meta"]["references"]["in"]["fullDetailOnly"] = left_out;
    whole["rows"] = Value::Array(kept);
    whole
}

/// How many positions of the list a compact page steps over (#1957).
pub(super) fn left_out(page: &Value) -> usize {
    let counts = &page["meta"]["references"]["in"]["fullDetailOnly"];
    ["modules", "externalPackages"]
        .iter()
        .map(|field| counts[*field].as_u64().unwrap_or(0) as usize)
        .sum()
}

/// How many files have a row with `view:"in"`.
pub(super) fn importing(rows: &[Value]) -> usize {
    rows.iter()
        .filter(|row| row["row"]["view"] == "in")
        .filter_map(|row| row["row"]["value"]["source"]["path"].as_str())
        .collect::<std::collections::BTreeSet<_>>()
        .len()
}

/// A full `language` row that has nothing to say but the language's name.
pub(super) fn without_files(row: &Value) -> bool {
    row["type"] == "language"
        && row["row"]["coverage"]
            .as_object()
            .unwrap()
            .values()
            .all(|count| count == 0)
        && row["row"]["semantic"]["available"] == false
}

struct Check {
    /// The quiet fields the page has a default for: there, a row that differs writes its value.
    shared: Vec<&'static str>,
    /// The page has one source set, which no key of the row names. [`expanded_rows`] has
    /// restored every other field.
    one_set: bool,
}

impl Check {
    /// Whether a reader would give the missing field another value than the quiet one: the
    /// page's default, or for a reference site its edge's freshness, which [`expected_row`]
    /// has already left out where they are equal.
    fn inherits(&self, field: &str, at: &str) -> bool {
        self.shared.contains(&field) || field == "freshness" && at.contains(".sites[")
    }

    /// Every difference, so that one run shows them all.
    fn compare(&self, short: &Value, expected: &Value, at: &str, found: &mut Vec<String>) {
        match (short, expected) {
            (Value::Object(short), Value::Object(expected)) => {
                let key = ["path", "package", "callerLookupKey"]
                    .iter()
                    .any(|name| expected.get(*name).is_some_and(Value::is_string));
                for (field, value) in expected {
                    let at = format!("{at}.{field}");
                    match short.get(field) {
                        // A ready-made call is whole.
                        Some(kept) if field == "nextCall" => {
                            if kept != value {
                                found.push(format!("{at} is {kept}, not {value}"));
                            }
                        }
                        Some(kept) => self.compare(kept, value, &at, found),
                        None if nothing(field, value) && !self.inherits(field, &at)
                            || self.one_set && key && field == "sourceSetId" => {}
                        None => found.push(format!("{at} is missing: {value}")),
                    }
                }
                for (field, value) in short {
                    if !expected.contains_key(field) && !nothing(field, value) {
                        found.push(format!("{at}.{field} is not in full detail: {value}"));
                    }
                }
            }
            (Value::Array(short), Value::Array(expected)) if short.len() == expected.len() => {
                for (index, (short, expected)) in short.iter().zip(expected).enumerate() {
                    self.compare(short, expected, &format!("{at}[{index}]"), found);
                }
            }
            _ if short == expected => {}
            _ => found.push(format!("{at} is {short}, not {expected}")),
        }
    }
}

/// The values that report nothing.
const QUIET: [(&str, &str); 3] = [
    ("freshness", "fresh"),
    ("boundaryReason", "none"),
    ("disposition", "resolved"),
];

/// Whether a compact answer may leave the field out: a missing field has nothing to report.
fn nothing(field: &str, value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Array(items) => items.is_empty(),
        Value::Object(fields) => fields.iter().all(|(field, value)| nothing(field, value)),
        _ => QUIET
            .iter()
            .any(|(quiet, word)| *quiet == field && value == word),
    }
}

fn source_sets(value: &Value, sets: &mut Vec<String>) {
    match value {
        Value::Object(fields) => {
            for (field, value) in fields {
                match value {
                    Value::String(set) if field == "sourceSetId" => {
                        if !sets.contains(set) {
                            sets.push(set.clone());
                        }
                    }
                    _ if field == "nextCall" => {}
                    _ => source_sets(value, sets),
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|item| source_sets(item, sets)),
        _ => {}
    }
}

fn remove(value: &mut Value, fields: &[&str]) {
    if let Some(value) = value.as_object_mut() {
        value.retain(|field, _| !fields.contains(&field.as_str()));
    }
}

fn each(value: &mut Value, change: impl FnMut(&mut Value)) {
    value.as_array_mut().into_iter().flatten().for_each(change);
}

fn merge(value: &mut Value, fields: &Value) {
    let fields = fields.as_object().unwrap().clone();
    value.as_object_mut().unwrap().extend(fields);
}

/// The oldest freshness anything in `value` has; compact rows write the row's once.
fn oldest(value: &Value) -> &'static str {
    let rank = |word: &str| {
        ["fresh", "possiblyStale", "stale"]
            .iter()
            .position(|at| *at == word)
    };
    let words: Vec<&'static str> = match value {
        Value::Object(fields) => fields
            .iter()
            .filter(|(field, _)| *field != "nextCall")
            .map(|(field, value)| match (field.as_str(), value) {
                ("freshness", Value::String(word)) if word == "stale" => "stale",
                ("freshness", Value::String(word)) if word == "possiblyStale" => "possiblyStale",
                ("projection", Value::Object(_)) => "possiblyStale",
                _ => oldest(value),
            })
            .collect(),
        Value::Array(items) => items.iter().map(oldest).collect(),
        _ => Vec::new(),
    };
    words
        .into_iter()
        .max_by_key(|word| rank(word))
        .unwrap_or("fresh")
}

/// A key as compact rows write it: the stable one, else the display key, else the syntax ID.
fn key(value: &Value) -> Option<Value> {
    ["stableLookupKey", "displayKey", "syntaxId"]
        .iter()
        .map(|field| &value[*field])
        .find(|key| key.is_string())
        .cloned()
}

/// Proofs and internal IDs: full detail only, wherever a row has them.
const PROOF: [&str; 7] = [
    "contentHash",
    "dependencyHash",
    "nativeRevisionId",
    "projection",
    "provenanceId",
    "revisionId",
    "staleBecause",
];

fn expected_row(tag: &str, short: &Value, detail: &Value, whole: &Value) -> Value {
    let documents = &whole["meta"]["native"]["documents"];
    let document = |doc: &Value| -> Value {
        let index = usize::try_from(doc.as_u64().unwrap()).unwrap();
        documents[index]["document"].clone()
    };
    let mut row = detail.clone();
    match tag {
        // #1966: a place in its file, named by the function around it or by the file.
        "use" => {
            remove(&mut row, &["document", "lines", "ownerSyntaxId", "range"]);
            merge(&mut row, &detail["document"]);
            row["line"] = detail["lines"]["start"].clone();
            named(short, &mut row);
        }
        "incoming_call" | "outgoing_call" => {
            remove(
                &mut row,
                &[
                    "binding",
                    "callId",
                    "calleeRange",
                    "callerDisplayKey",
                    "displayKey",
                    "doc",
                    "historicalFreshness",
                    "lines",
                    "matchedBy",
                    "ordinal",
                    "ownerSyntaxId",
                    "projection",
                    "range",
                    "semanticBasisRef",
                    "staleBecause",
                    "targetId",
                ],
            );
            if row["calleeTextTruncated"] == false {
                remove(&mut row, &["calleeTextTruncated"]);
            }
            merge(&mut row, &document(&detail["doc"]));
            row["line"] = detail["lines"]["start"].clone();
            if tag == "incoming_call" {
                // The key a compact row adds, which names the file.
                assert!(short["callerLookupKey"].is_string(), "{short}");
                row["callerLookupKey"] = short["callerLookupKey"].clone();
            }
            named(short, &mut row);
            // Its target, but not the section's root, which every caller's call has.
            let root = &whole["meta"]["native"]["root"]["symbolId"];
            let declared = &detail["binding"]["declaredTarget"];
            let internal = declared["kind"] == "internal" && detail["targetId"].is_string();
            let external = declared["kind"] == "external" && detail["disposition"] == "external";
            if internal || external {
                // A bound target needs no name hints.
                remove(&mut row, &["nativeCandidates"]);
            }
            if external {
                row["target"] = declared.clone();
            } else if detail["targetId"].is_string() && detail["targetId"] != *root {
                if internal {
                    row["target"] = json!({"kind":"internal","syntaxId":detail["targetId"]});
                    let place = if declared["document"].is_object() {
                        declared["document"].clone()
                    } else {
                        document(&declared["doc"])
                    };
                    merge(&mut row["target"], &place);
                } else {
                    row["targetId"] = detail["targetId"].clone();
                }
            }
            each(&mut row["nativeCandidates"]["items"], |hint| {
                let place = document(&hint["doc"]);
                merge(hint, &place);
                remove(hint, &["doc", "range"]);
            });
        }
        "producerCalls" => {
            remove(
                &mut row,
                &[
                    "document",
                    "lines",
                    "ownerSyntaxId",
                    "projection",
                    "provenanceId",
                    "range",
                    "revisionId",
                    "subjectSyntaxId",
                    "targetDocument",
                    "targetSyntaxId",
                ],
            );
            merge(&mut row, &detail["document"]);
            row["line"] = detail["lines"]["start"].clone();
            if detail.get("callerLookupKey").is_some() {
                if detail["callerLookupKey"].is_null() {
                    row["callerLookupKey"] = detail["ownerSyntaxId"].clone();
                }
                named(short, &mut row);
            } else {
                row["target"] = detail["targetDocument"].clone();
                row["target"]["kind"] = json!("internal");
                row["target"]["syntaxId"] = detail["targetSyntaxId"].clone();
            }
            if detail["inMacro"] == true {
                remove(&mut row, &["expansion"]);
            } else {
                let expansion = &detail["expansion"];
                row["expansion"] = json!({"origin":expansion["origin"],
                    "trigger":expansion["trigger"]["kind"]});
            }
        }
        "references" => remove(&mut row, &["revisionId", "provenanceId"]),
        // #1783: an end without `target` has the one its view and group give, and a null
        // `target` (unresolved sites) is always there.
        "reference_group" => {
            assert!(short.get("target").is_some(), "{short}");
            for side in ["source", "target"] {
                let group = json!({"kind":detail["view"],"target":detail[side]["group"]});
                if detail[side]["group"].is_string() && detail[side]["target"] == group {
                    remove(&mut row[side], &["target"]);
                } else if detail[side].get("target") == Some(&Value::Null) {
                    // Without it, the reader would take the group as its target.
                    assert_eq!(short[side].get("target"), Some(&Value::Null), "{short}");
                }
            }
        }
        "declaration" => {
            remove(&mut row, &["document"]);
            merge(&mut row, &detail["document"]);
            let value = &mut row["value"];
            remove(value, &["doc", "displayKey", "evidence"]);
            for field in ["evidenceTier", "freshness"] {
                value[field] = detail["value"]["evidence"][field].clone();
            }
            remove(
                &mut value["declaration"],
                &[
                    "ancestors",
                    "header",
                    "key",
                    "lookupKey",
                    "nameRange",
                    "range",
                ],
            );
            if value["stableLookupKey"].is_string() {
                remove(&mut value["declaration"], &["syntaxId"]);
            }
        }
        "membership" => {
            remove(&mut row, &["document"]);
            merge(&mut row, &detail["document"]);
            row["app"] = detail["app"]["app"]["name"].clone();
            row["layer"] = detail["layer"]["name"].clone();
        }
        "metric" => {
            remove(
                &mut row,
                &["sourceSetId", "language", "sid", "range", "value"],
            );
            let metric = whole["meta"]["metrics"]["metric"].as_str().unwrap();
            row[metric] = detail["value"].clone();
            // A compact row says where to look instead.
            assert!(short["lookupKey"].is_string() && short["lines"].is_object());
            row["lookupKey"] = short["lookupKey"].clone();
            row["lines"] = short["lines"].clone();
        }
        "source_line" => {
            row = json!({"line":detail["startLine"],"text":detail["text"],
                "evidenceTier":detail["evidence"]["evidenceTier"],
                "freshness":detail["evidence"]["freshness"]});
            if detail["endLine"] != detail["startLine"] {
                row["endLine"] = detail["endLine"].clone();
            }
        }
        "language" => {
            remove(&mut row, &["nativeCoverageTier"]);
            remove(
                &mut row["semantic"],
                &[
                    "coverage",
                    "note",
                    "partialReasons",
                    "producerId",
                    "reimport",
                    "sites",
                ],
            );
        }
        "app" => remove(&mut row["app"], &["source"]),
        "configured_dependency" => {
            row = json!({"source":detail["source"]["name"],
                "destination":detail["destination"]["name"],
                "sourceApp":detail["sourceApp"]["ordinal"],
                "destinationApp":detail["destinationApp"]["ordinal"]});
        }
        // Its header is once in the metadata.
        "governance" => row = json!({"paths":detail["paths"]}),
        "handler" => keyed(&mut row),
        "endpoint" => keyed(&mut row["handler"]),
        "endpoint_site" => remove(&mut row, &["endpoint"]),
        "reference_module" => {
            remove(&mut row["value"], &PROOF);
            located(&mut row["value"]["identity"]);
        }
        "reference_external_package" => {
            each(&mut row["value"]["evidence"], |item| remove(item, &PROOF));
        }
        "rule_external_package" => each(&mut row["evidence"], |item| remove(item, &PROOF)),
        "reference_production" | "reference_test" | "observed_user" => {
            remove(&mut row, &["file"]);
            if let Some(member) = row.get_mut("target") {
                let kind = member["kind"].clone();
                let name = if kind == "app" {
                    member["app"]["app"]["name"].clone()
                } else {
                    member["layer"]["name"].clone()
                };
                *member = json!({"kind":kind,"name":name});
            }
            let edge = &mut row["value"];
            let age = oldest(edge);
            let end = edge["target"].clone();
            each(&mut edge["sites"], |found| {
                *found = site(found, &end);
                if found["freshness"] == age {
                    remove(found, &["freshness"]);
                }
            });
            remove(edge, &["projection"]);
            edge["freshness"] = json!(age);
            nonzero(&mut edge["kindCounts"]);
            located(&mut edge["source"]);
            located(&mut edge["target"]);
        }
        "reference_unresolved" => {
            remove(&mut row, &["file"]);
            let value = &mut row["value"];
            let age = oldest(&value["site"]);
            value["site"] = site(&value["site"], &Value::Null);
            remove(&mut value["site"], &["freshness"]);
            value["freshness"] = json!(age);
            value["disposition"] = json!("unresolved");
            located(&mut value["source"]);
        }
        "rule_instance" | "rule_test_only" => rule(&mut row, detail),
        "workspace_status" => remove(&mut row["searchIndex"], &["configuration"]),
        "no_app" | "rule_unassigned" => {}
        _ => panic!("{tag} has no comparison"),
    }
    row
}

/// A caller's file is left out exactly when its key starts with it.
fn named(short: &Value, row: &mut Value) {
    let path = row["path"].as_str().unwrap();
    let key = row["callerLookupKey"].as_str().unwrap_or_default();
    // A reader takes the file from the key: what is before its first `::`.
    if key.split_once("::").is_some_and(|(file, _)| file == path) {
        assert!(short.get("path").is_none(), "{short}");
        remove(row, &["path"]);
    }
}

/// A stable key needs no syntax ID beside it.
fn keyed(value: &mut Value) {
    if value["stableLookupKey"].is_string() {
        remove(value, &["syntaxId"]);
    }
}

/// A module is named by its path.
fn located(value: &mut Value) {
    if value["path"].is_string() {
        remove(value, &["sid"]);
    }
}

fn nonzero(counts: &mut Value) {
    if let Some(counts) = counts.as_object_mut() {
        counts.retain(|_, count| count != &json!(0));
    }
}

/// A reference site: its line, relation, spelling, mapping, owner key and target.
fn site(detail: &Value, edge_target: &Value) -> Value {
    let mut site = detail.clone();
    remove(&mut site, &PROOF);
    remove(
        &mut site,
        &[
            "callId",
            "caller",
            "callerReason",
            "lines",
            "owner",
            "ownerSyntaxId",
            "range",
            "role",
        ],
    );
    site["line"] = detail["lines"]["start"].clone();
    site["ownerLookupKey"] = key(&detail["owner"])
        .filter(|_| detail["owner"]["displayKey"].is_null())
        .unwrap_or_else(|| detail["ownerSyntaxId"].clone());
    if detail["target"].is_object() {
        let target = &detail["target"];
        site["target"] = json!({"syntaxId":target["syntaxId"],"line":target["lines"]["start"]});
        if target["document"]["path"] != edge_target["path"] {
            merge(&mut site["target"], &target["document"]);
        }
    }
    site["freshness"] = json!(oldest(detail));
    site
}

fn rule(row: &mut Value, detail: &Value) {
    let target = &detail["target"];
    // A rule about one declaration of a file names it by ID.
    let declares =
        |site: &Value| site["kind"] == "declaration" && site["syntaxId"] == target["sid"];
    let declared = detail["constraints"]
        .as_array()
        .is_some_and(|all| !all.is_empty())
        || detail["evidence"].as_array().unwrap().iter().any(declares);
    if !declared {
        located(&mut row["target"]);
    }
    located(&mut row["destination"]);
    remove(row, &["projection"]);
    row["freshness"] = json!(oldest(detail));
    nonzero(&mut row["kindCounts"]);
    if detail["excepted"] == false {
        remove(row, &["excepted"]);
    }
    if detail["omittedEvidence"] == 0 {
        remove(row, &["omittedEvidence"]);
    }
    each(&mut row["evidence"], |site| *site = evidence(site, target));
    each(&mut row["constraints"], |constraint| {
        remove(constraint, &["projection"]);
        each(&mut constraint["evidence"], |site| {
            *site = evidence(site, target)
        });
    });
}

fn evidence(detail: &Value, target: &Value) -> Value {
    let mut site = detail.clone();
    remove(&mut site, &PROOF);
    remove(
        &mut site,
        &["callId", "caller", "document", "lines", "owner", "target"],
    );
    if detail["lines"]["start"].is_null() {
        site["range"] = detail["range"].clone();
    } else {
        remove(&mut site, &["range"]);
        site["line"] = detail["lines"]["start"].clone();
    }
    // The row's target names the file, unless the evidence is in another one.
    if detail["document"]["path"] != target["path"] {
        merge(&mut site, &detail["document"]);
    }
    let owner = key(&detail["owner"]).or_else(|| key(&detail["caller"]));
    if owner.is_some() {
        remove(&mut site, &["callerReason", "syntaxId"]);
    } else if detail["syntaxId"] == target["sid"] {
        remove(&mut site, &["syntaxId"]);
    }
    site["owner"] = json!(owner);
    site["target"] = json!(key(&detail["target"]));
    if detail["relationKind"].is_string() {
        remove(&mut site, &["kind"]);
    }
    site["freshness"] = json!(oldest(detail));
    site
}

fn expected_meta(short: &Value, whole: &Value) -> Value {
    let (kept, detail) = (&short["meta"], &whole["meta"]);
    let mut meta = detail.clone();
    // Compared by [`warnings`], and by the rows it restores.
    remove(&mut meta, &["labels", "native", "referenceProvenance"]);
    for field in ["labels", "defaults"] {
        if let Some(value) = kept.get(field) {
            meta[field] = value.clone();
        }
    }
    if detail["workspace"].is_object() {
        remove(&mut meta["workspace"], &["limits"]);
        meta["workspace"]["languagesWithoutFiles"] = whole["rows"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| without_files(row))
            .map(|row| row["row"]["language"].clone())
            .collect();
    }
    let native = &detail["native"];
    let direction = ["incoming", "outgoing"]
        .map(|direction| &native[direction])
        .into_iter()
        .find(|direction| direction.is_object());
    if let Some(direction) = direction {
        meta["completeness"] = summary(direction);
        // #1966: beside the calls' summary, without its note.
        if direction["uses"].is_object() {
            meta["uses"] = direction["uses"].clone();
            remove(&mut meta["uses"], &["note"]);
        }
        if detail["endpoints"].is_object() {
            let root = &native["root"];
            let named = ["stableLookupKey", "symbolId"]
                .iter()
                .map(|field| &root[*field])
                .find(|key| key.is_string());
            meta["root"] = json!({"path":root["document"]["path"],"lookupKey":named});
        }
    }
    if detail["referenceCoverage"]["gapDocuments"] == 0 {
        remove(&mut meta, &["referenceCoverage"]);
    }
    for (view, header) in meta["references"].as_object_mut().into_iter().flatten() {
        if header.is_object() {
            *header = reference_header(header, &kept["references"][view]["limits"]);
        }
    }
    if detail["rules"].is_object() {
        let rules = &mut meta["rules"];
        remove(rules, &["semanticBases"]);
        rules["rulesFile"] = detail["rules"]["rulesFile"]["path"].clone();
        let check = &mut rules["check"];
        counted(check);
        // The checker's texts are warnings here, with their counts.
        remove(
            check,
            &[
                "apps",
                "noApp",
                "indexGeneration",
                "indexRevision",
                "limitations",
                "partial",
                "rulesVersion",
            ],
        );
        if check["unassignedFileCount"] == 0 {
            remove(check, &["unassignedFileCount"]);
        }
        // The header that each full governance row repeats.
        let governed = whole["rows"].as_array().unwrap().iter();
        if let Some(row) = governed.clone().find(|row| row["type"] == "governance") {
            let mut header = row["row"].clone();
            remove(
                &mut header,
                &[
                    "indexGeneration",
                    "indexRevision",
                    "limitations",
                    "paths",
                    "rulesFile",
                    "rulesForVersion",
                ],
            );
            header["verdicts"] = kept["rules"]["governance"]["verdicts"].clone();
            rules["governance"] = header;
        }
    }
    if detail["structure"].is_object() {
        each(&mut meta["structure"]["externalPackages"], |package| {
            each(&mut package["evidence"], |item| remove(item, &PROOF));
        });
    }
    if detail["endpoints"].is_object() {
        meta["endpoints"]["query"] = json!({"extracted":detail["endpoints"]["query"]["extracted"]});
        if let Some(handler) = meta["endpoints"]["target"].get_mut("handler") {
            keyed(handler);
        }
    }
    if detail["source"].is_object() {
        let source = &detail["source"];
        meta["source"] =
            json!({"path":source["document"]["path"],"totalLines":source["totalLines"]});
    }
    if detail["metrics"].is_object() {
        let metrics = &mut meta["metrics"];
        remove(metrics, &["partialFiles"]);
        if metrics["partialFileCount"] == 0 {
            remove(metrics, &["partialFileCount"]);
        }
    }
    meta
}

/// A call list's `meta.completeness`.
fn summary(direction: &Value) -> Value {
    let mut summary = direction["completeness"].clone();
    let counts = |causes: &[&str]| -> u64 {
        let listed = direction["completeness"]["causes"].as_array();
        listed
            .into_iter()
            .flatten()
            .filter(|entry| causes.iter().any(|cause| entry["cause"] == *cause))
            .map(|entry| entry["count"].as_u64().unwrap())
            .sum()
    };
    no_file(&mut summary);
    // The causes and the unverified includes are counted warnings; see [`warnings`].
    remove(
        &mut summary,
        &[
            "causes",
            "gapCauses",
            "gaps",
            "note",
            "truncated",
            "unverifiedIncludes",
        ],
    );
    let listed = summary["gapCandidates"].as_array().map_or(0, Vec::len) as u64;
    each(&mut summary["gapCandidates"], |place| {
        remove(place, &["region", "unverified"]);
    });
    let places = counts(&["name", "alias", "literal", "bounds"]);
    if places > listed {
        summary["gapCandidateCount"] = json!(places);
    }
    for omitted in ["boundElsewhereOmitted", "pointsElsewhereOmitted"] {
        if direction[omitted].as_u64().is_some_and(|count| count > 0) {
            summary[omitted] = direction[omitted].clone();
        }
    }
    summary
}

/// A relation's header in `meta.references`.
fn reference_header(detail: &Value, limits: &Value) -> Value {
    let mut header = detail["completeness"].clone();
    no_file(&mut header);
    remove(&mut header, &["gapCauses", "gaps", "note", "truncated"]);
    // Its own limits, and a code for each limitation's text.
    let codes = limits.as_array().unwrap();
    for limit in header["limits"].as_array().into_iter().flatten() {
        assert!(codes.contains(limit), "{limit} is missing: {limits}");
    }
    let texts = detail["limitations"].as_array().unwrap();
    assert!(codes.len() >= texts.len(), "{limits} for {texts:?}");
    assert!(
        codes
            .iter()
            .all(|code| !code.as_str().unwrap().contains(' ')),
        "{limits}"
    );
    header["limits"] = limits.clone();
    header["counts"] = detail["counts"].clone();
    for field in [
        "partialFiles",
        "semanticDocumentStatus",
        "files",
        "fullDetailOnly",
    ] {
        header[field] = detail[field].clone();
    }
    counted(&mut header);
    header
}

/// A relation that had no file to search says so in its note, and here in its limits (#1856,
/// #1863).
fn no_file(summary: &mut Value) {
    let note = summary["note"].as_str().unwrap_or_default();
    let code = if note == EMPTY_INDEX {
        "indexEmpty"
    } else {
        "noFileSelected"
    };
    if note == EMPTY_INDEX || note.starts_with("No indexed file") {
        let mut limits = summary["limits"].as_array().cloned().unwrap_or_default();
        limits.push(json!(code));
        summary["limits"] = Value::Array(limits);
    }
}

/// The note, and the warning, of a relation over an index without files.
const EMPTY_INDEX: &str = "The index has no files.";

/// The partial files by their number, and only the states that some document is in.
fn counted(header: &mut Value) {
    let files = header["partialFiles"].as_array().map_or(0, Vec::len);
    remove(header, &["partialFiles"]);
    if files > 0 {
        header["partialFileCount"] = json!(files);
    }
    nonzero(&mut header["semanticDocumentStatus"]);
}

/// What the full section says is off is a compact warning. Checked are its own warnings by
/// code, and the counts of unproven sites, of gaps by cause, of partly read files and of the
/// checker's limitations. `staleEvidence` is only asserted by its own tests.
fn warnings(short: &Value, whole: &Value, found: &mut Vec<String>) {
    let labels = &short["meta"]["labels"];
    // One section's labels are the envelope's, which [`super::explore_short`] passes in.
    let given: Map<String, Value> = labels["warnings"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|warning| {
            let code = warning["code"].as_str().unwrap().to_owned();
            (code, warning["count"].clone())
        })
        .collect();
    let detail = &whole["meta"];
    // `meta.rules` alone is only the rules file that a declaration or a symbol names.
    let observed = [
        &detail["endpoints"],
        &detail["metrics"],
        &detail["rules"]["check"],
    ]
    .iter()
    .any(|observed| observed.is_object());
    if observed && given.contains_key("coverageIncomplete") {
        found.push("an observed section is not explained by observedOnly".to_owned());
    }
    // The rules of a symbol, or of a file that isn't indexed.
    if whole["aspect"] == "rules" && !observed && given.contains_key("observedOnly") {
        found.push("rules that nothing was checked for have observedOnly".to_owned());
    }
    for warning in detail["labels"]["warnings"].as_array().unwrap() {
        let code = if warning["message"] == EMPTY_INDEX {
            "indexEmpty"
        } else {
            warning["code"].as_str().unwrap()
        };
        if code != "coverageIncomplete" && !given.contains_key(code) {
            found.push(format!("the warning {code} is missing"));
        }
    }
    if detail["endpoints"].is_object() && !given.contains_key("observedOnly") {
        found.push("an endpoint's section has no observedOnly".to_owned());
    }
    let native = ["incoming", "outgoing"].map(|direction| &detail["native"][direction]);
    let mut counts = [
        "unprovenSites",
        "unprovenMentions",
        "unreadSource",
        "unmeasuredSource",
        "macroText",
    ]
    .map(|code| (code, 0));
    let mut add = |code: &str, count: u64| {
        counts
            .iter_mut()
            .find(|(known, _)| *known == code)
            .unwrap()
            .1 += count;
    };
    let number = |value: &Value| value.as_u64().unwrap_or(0);
    let headers = ["out", "in", "users"].map(|view| &detail["references"][view]);
    for relation in native.into_iter().chain(headers) {
        let completeness = &relation["completeness"];
        add("unprovenSites", number(&completeness["unprovenSites"]));
        let Some(causes) = completeness["causes"].as_array() else {
            add("unmeasuredSource", number(&completeness["gapDocuments"]));
            continue;
        };
        let spelled = causes.iter().any(|entry| {
            let cause = entry["cause"].as_str().unwrap();
            ["name", "alias", "bounds", "unread", "include"].contains(&cause)
        });
        for entry in causes {
            match entry["cause"].as_str().unwrap() {
                "name" | "alias" | "bounds" => add("unprovenMentions", number(&entry["count"])),
                "unread" | "include" => add("unreadSource", number(&entry["count"])),
                // Counted by its own field, below.
                "unverifiedInclude" => {}
                _ if spelled => {}
                _ => add("macroText", number(&entry["count"])),
            }
        }
    }
    let files = detail["rules"]["check"]["partialFiles"]
        .as_array()
        .map_or(0, Vec::len) as u64;
    add(
        "unmeasuredSource",
        files + number(&detail["metrics"]["partialFileCount"]),
    );
    for row in whole["rows"].as_array().unwrap() {
        if row["type"] == "language" {
            let coverage = &row["row"]["coverage"];
            let files = number(&coverage["partial"]) + number(&coverage["failed"]);
            add("unmeasuredSource", files);
        }
    }
    for (code, count) in counts {
        if given.get(code).map_or(0, number) != count {
            found.push(format!("{code} is not {count}: {given:?}"));
        }
    }
    let includes: u64 = native
        .iter()
        .filter_map(|direction| direction["completeness"]["unverifiedIncludes"].as_u64())
        .sum();
    if given
        .get("unverifiedInclude")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        != includes
    {
        found.push(format!("{includes} unverified includes, not {given:?}"));
    }
    let notes = native.map(|direction| {
        let note = direction["completeness"]["note"].as_str();
        note.unwrap_or_default().to_lowercase()
    });
    let left_out: u64 = notes
        .iter()
        .filter_map(|note| note.split_once(" in closures that no named function links"))
        .map(|(before, _)| before.rsplit(' ').nth(1).unwrap().parse::<u64>().unwrap())
        .sum();
    if given.get("closureCallsLeftOut").map_or(0, number) != left_out {
        found.push(format!("{left_out} closure calls left out, not {given:?}"));
    }
    let closure = notes
        .iter()
        .any(|note| note.contains("a closure has no name to call"));
    if given.contains_key("closureTarget") != closure {
        found.push(format!("a closure is the target: {closure}, not {given:?}"));
    }
    // A call list's truncation is the section's, or one of these codes says it.
    let codes = ["closureCallsLeftOut", "closureTarget"];
    let cut = !whole["page"]["nextOffset"].is_null()
        || codes.iter().any(|code| given.contains_key(*code));
    for direction in native.iter().filter(|direction| direction.is_object()) {
        // A byte cut can end the two pages at different rows.
        if short["page"] == whole["page"] && direction["completeness"]["truncated"] != cut {
            found.push(format!("the list's truncation isn't {cut}: {given:?}"));
        }
    }
    let uncounted = native.iter().any(|direction| {
        direction["completeness"]["note"]
            .as_str()
            .is_some_and(|note| note.to_lowercase().contains("pass expectedbasis"))
    });
    if given.contains_key("earlierSitesUncounted") != uncounted {
        found.push(format!(
            "earlier sites uncounted: {uncounted}, not {given:?}"
        ));
    }
    let mut unjudged = Map::new();
    for text in detail["rules"]["check"]["limitations"]
        .as_array()
        .into_iter()
        .flatten()
    {
        // Each number is right before what it counts.
        let text = text.as_str().unwrap();
        for (phrase, code) in LIMITATIONS {
            let count = text
                .find(phrase)
                .and_then(|at| text[..at].rsplit([' ', '(']).next()?.parse::<u64>().ok());
            if let Some(count) = count.filter(|count| *count > 0) {
                unjudged.insert(code.to_owned(), json!(count));
            }
        }
    }
    for (_, code) in LIMITATIONS {
        if given.get(code) != unjudged.get(code) {
            found.push(format!("{code} is not {:?}: {given:?}", unjudged.get(code)));
        }
    }
}

/// What a checker limitation counts, and its code.
const LIMITATIONS: [(&str, &str); 7] = [
    (" unresolved reference", "unjudgedReferences"),
    (" unresolved endpoint call", "unjudgedEndpointCalls"),
    (" call whose", "unjudgedCalls"),
    (" calls whose", "unjudgedCalls"),
    (" Cargo manifest", "unprovedManifests"),
    (" build manifest", "unreadManifests"),
    (" nested rules file", "unreadRulesFiles"),
];

/// The comparison notices a quiet value that is dropped where a reader would take another one.
#[test]
fn a_dropped_quiet_value_that_a_reader_would_inherit_is_a_difference() {
    let key = |path: &str| json!({"path":path,"sourceSetId":"set","language":"rust"});
    let short_key = |path: &str| json!({"path":path,"language":"rust"});
    let section = |tag: &str, row: Value, defaults: Value| {
        json!({"aspect":"rules","page":{},"rows":[{"type":tag,"row":row}],
            "meta":{"labels":{"warnings":[]},"defaults":defaults}})
    };
    // A fresh site of an edge that isn't fresh.
    let site = |line: u64, freshness: &str| {
        json!({"lines":{"start":line},"relationKind":"call","ownerSyntaxId":"sid:o",
            "freshness":freshness})
    };
    let short_site =
        |line: u64| json!({"line":line,"relationKind":"call","ownerLookupKey":"sid:o"});
    let edge = |source: Value, target: Value, sites: Value| {
        json!({"view":"in","value":{"source":source,"target":target,
            "freshness":"possiblyStale","sites":sites}})
    };
    let whole = section(
        "reference_production",
        edge(
            key("a.rs"),
            key("b.rs"),
            json!([site(1, "fresh"), site(2, "possiblyStale")]),
        ),
        Value::Null,
    );
    let mut fresh = short_site(1);
    fresh["freshness"] = json!("fresh");
    let mut short = section(
        "reference_production",
        edge(
            short_key("a.rs"),
            short_key("b.rs"),
            json!([fresh, short_site(2)]),
        ),
        json!({}),
    );
    assert_eq!(differences(&short, &whole), [""; 0]);
    remove(
        &mut short["rows"][0]["row"]["value"]["sites"][0],
        &["freshness"],
    );
    assert_eq!(differences(&short, &whole).len(), 1, "{short}");

    // A fresh rule row on a page whose other rows share another freshness.
    let rule = |target: Value| {
        json!({"rule":"r","status":"conforms","target":target,"evidence":[],
            "freshness":"fresh"})
    };
    let whole = section("rule_instance", rule(key("a.rs")), Value::Null);
    let mut short = section(
        "rule_instance",
        rule(short_key("a.rs")),
        json!({"freshness":"possiblyStale"}),
    );
    assert_eq!(differences(&short, &whole), [""; 0]);
    remove(&mut short["rows"][0]["row"], &["freshness"]);
    assert_eq!(differences(&short, &whole).len(), 1, "{short}");
}
