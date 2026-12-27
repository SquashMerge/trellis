//! #1852: the short form of a compact answer, over [`super::compact`]'s rows. A fact is
//! written once, a missing field means nothing to report, and what only a detailed read
//! needs (internal IDs, byte ranges, proofs, explanations) is in `detail:"full"` alone.
use super::compact::{INCOMING_DEFAULTS, OUTGOING_DEFAULTS};
use crate::mcp::projection::hoist_defaults;
use serde_json::{Map, Value, json};

/// Values that report nothing: a row leaves them out unless `meta.defaults` has the field.
const QUIET: [(&str, &str); 3] = [
    ("freshness", "fresh"),
    ("boundaryReason", "none"),
    ("disposition", "resolved"),
];

/// A compact answer's warning codes, in the order it lists them.
pub(super) const CODES: [&str; 23] = [
    "coverageIncomplete",
    "unprovenSites",
    "unprovenMentions",
    "unreadSource",
    "unmeasuredSource",
    "macroText",
    "unverifiedInclude",
    "earlierSitesUncounted",
    "closureCallsLeftOut",
    "closureTarget",
    "observedOnly",
    "unjudgedReferences",
    "unjudgedEndpointCalls",
    "unjudgedCalls",
    "unreadManifests",
    "unprovedManifests",
    "unreadRulesFiles",
    "staleEvidence",
    "staleTarget",
    "bindingAmbiguous",
    "noFileSelected",
    "indexEmpty",
    "syntaxOnly",
];
/// The codes that say which source or site could be missing, more exactly than
/// `coverageIncomplete`.
const COVERAGE: [&str; 5] = [
    "unprovenMentions",
    "unreadSource",
    "unmeasuredSource",
    "macroText",
    "unverifiedInclude",
];

/// Shorten a projected compact section, its rows already marked. Its labels keep every field
/// until [`finish`], since a byte cut still changes them. `unlisted` has the
/// codes of what a call list leaves out that only its section knows.
pub(super) fn section(section: &mut Value, unlisted: &[(&'static str, Option<u64>)]) {
    let codes = codes(section, unlisted);
    let Value::Array(mut rows) = section["rows"].take() else {
        return;
    };
    let mut meta = section["meta"].take();
    if meta["workspace"].is_object() {
        overview(&mut rows, &mut meta["workspace"]);
    }
    let mut verdicts = Vec::new();
    for tagged in &mut rows {
        let tag = tagged["type"].as_str().unwrap_or_default().to_owned();
        row(&tag, &mut tagged["row"], &mut verdicts);
    }
    header(&mut meta, verdicts);
    let mut defaults = share(&mut rows);
    // An absent quiet value says the same as a default of it.
    defaults.retain(|field, value| !value.is_null() && !quiet(field, value));
    for tagged in &mut rows {
        let tag = tagged.get("type").or_else(|| defaults.get("type"));
        // Its null target means unresolved sites (#1783), never nothing to report.
        if tag.is_none_or(|tag| tag != "reference_group") {
            clean(&mut tagged["row"], &defaults);
        }
    }
    let mut labels = meta["labels"].take();
    labels["warnings"] = codes;
    clean(&mut meta, &Map::new());
    if !meta.is_object() {
        meta = json!({});
    }
    if !defaults.is_empty() {
        meta["defaults"] = Value::Object(defaults);
    }
    meta["labels"] = labels;
    section["rows"] = Value::Array(rows);
    section["meta"] = meta;
}

/// #1941: the workspace overview names the languages without files once, and leaves the
/// server's limits and the search model's configuration to full detail.
fn overview(rows: &mut Vec<Value>, workspace: &mut Value) {
    let mut without = Vec::new();
    rows.retain(|tagged| {
        let row = &tagged["row"];
        let empty = tagged["type"] == "language"
            && row["semantic"]["available"] == false
            && [&row["coverage"], &row["semantic"]["documentStatus"]]
                .into_iter()
                .all(|counts| {
                    counts
                        .as_object()
                        .is_some_and(|counts| counts.values().all(|count| count == 0))
                });
        if empty {
            without.push(row["language"].clone());
        }
        !empty
    });
    for tagged in rows {
        if tagged["type"] == "workspace_status" {
            omit(&mut tagged["row"]["searchIndex"], &["configuration"]);
        }
    }
    omit(workspace, &["limits"]);
    workspace["languagesWithoutFiles"] = Value::Array(without);
}

/// Drop what an answer has nothing to report on, once its labels are final.
pub(super) fn finish(envelope: &mut Value) {
    let data = &mut envelope["data"];
    if let Some(sections) = data["sections"].as_array_mut() {
        // One section's labels are the envelope's.
        let several = sections.len() > 1;
        for section in sections {
            let Some(meta) = section["meta"].as_object_mut() else {
                continue;
            };
            let Some(Value::Object(mut labels)) = meta.remove("labels") else {
                continue;
            };
            labels.remove("semanticStatus");
            report_only(&mut labels, &["partial", "truncated"]);
            if several && !labels.is_empty() {
                meta.insert("labels".to_owned(), Value::Object(labels));
            }
        }
    }
    if let Some(omitted) = data["omitted"].as_array_mut() {
        let unrequested = |entry: &Value| entry["reason"] == "not_requested";
        let aspects: Vec<Value> = omitted
            .iter()
            .filter(|entry| unrequested(entry))
            .map(|entry| entry["aspect"].clone())
            .collect();
        omitted.retain(|entry| !unrequested(entry));
        if !aspects.is_empty() {
            omitted.push(json!({"reason":"not_requested","aspects":aspects}));
        }
    }
    // Its lookup key names one of these; another kind's identity says which one it is. A path
    // that isn't indexed says so there alone (#1783).
    if matches!(
        data["resolved"]["kind"].as_str(),
        Some("symbol" | "file" | "directory")
    ) && data["resolved"]["identity"]["indexed"] != false
    {
        omit(&mut data["resolved"], &["identity"]);
    }
    if let Some(envelope) = envelope.as_object_mut() {
        report_only(envelope, &["partial", "catchingUp"]);
    }
}

/// Leave out empty label fields, and the listed flags when they are false.
fn report_only(labels: &mut Map<String, Value>, flags: &[&str]) {
    labels.retain(|field, value| match field.as_str() {
        "warnings" | "semanticStatus" | "truncationReason" => !empty(value),
        field => !(flags.contains(&field) && value == &json!(false)),
    });
}

/// Every reason the section reports, as `{code}` or `{code,count}`. A partial section that
/// its cursor does not explain always has one.
fn codes(section: &Value, unlisted: &[(&'static str, Option<u64>)]) -> Value {
    let (meta, labels) = (&section["meta"], &section["meta"]["labels"]);
    let mut found: Vec<(&str, Option<u64>)> = Vec::new();
    let mut add = |code: &'static str, count: Option<u64>| {
        if count == Some(0) {
            return;
        }
        match found.iter_mut().find(|(seen, _)| *seen == code) {
            Some((_, total)) => *total = total.zip(count).map(|(a, b)| a + b),
            None => found.push((code, count)),
        }
    };
    let mut unexplained = false;
    for warning in labels["warnings"].as_array().into_iter().flatten() {
        match CODES.iter().find(|code| warning["code"] == **code) {
            Some(&"coverageIncomplete") => unexplained = true,
            Some(code) => add(code, None),
            None => {}
        }
    }
    let number = |value: &Value| value.as_u64().unwrap_or(0);
    let native = ["incoming", "outgoing"].map(|direction| &meta["native"][direction]);
    let references = ["out", "in", "users"].map(|header| &meta["references"][header]);
    for relation in native.into_iter().chain(references) {
        let completeness = &relation["completeness"];
        add(
            "unprovenSites",
            Some(number(&completeness["unprovenSites"])),
        );
        let documents = number(&completeness["gapDocuments"]);
        if let Some(causes) = completeness["causes"].as_array() {
            let count = |codes: &[&str]| -> u64 {
                causes
                    .iter()
                    .filter(|entry| codes.iter().any(|code| entry["cause"] == *code))
                    .map(|entry| number(&entry["count"]))
                    .sum()
            };
            let (mentions, unread) = (
                count(&["name", "alias", "bounds"]),
                count(&["unread", "include"]),
            );
            add("unprovenMentions", Some(mentions));
            add("unreadSource", Some(unread));
            // Beyond what `textual` claims: the included file could hold a caller (#1795).
            add(
                "unverifiedInclude",
                Some(number(&completeness["unverifiedIncludes"])),
            );
            if mentions + unread == 0 {
                let includes = count(&["unverifiedInclude"]);
                add("macroText", Some(documents.saturating_sub(includes)));
            }
        } else {
            add("unmeasuredSource", Some(documents));
        }
    }
    for (code, count) in unlisted {
        add(code, *count);
    }
    let check = &meta["rules"]["check"];
    let files = number(&check["partialFileCount"]) + number(&meta["metrics"]["partialFileCount"]);
    add("unmeasuredSource", Some(files));
    for (code, count) in check["limitations"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|text| crate::rules::limitation_codes(text.as_str()?))
        .flatten()
    {
        add(code, Some(count));
    }
    for row in section["rows"].as_array().into_iter().flatten() {
        if row["type"] == "language" {
            let coverage = &row["row"]["coverage"];
            let files = number(&coverage["partial"]) + number(&coverage["failed"]);
            add("unmeasuredSource", Some(files));
        }
    }
    // A header is partial when semantic evidence of its documents is not current.
    if check["partial"] == true
        || references.iter().any(|header| header["partial"] == true)
        || stale(&section["rows"])
    {
        add("staleEvidence", None);
    }
    // Rules, endpoints, metrics and structure report what the index holds, never the whole
    // relation. An endpoint's callees do too: which function handles it was only observed.
    if labels["partial"] == true
        && [
            check,
            &meta["rules"]["governance"],
            &meta["endpoints"],
            &meta["metrics"],
            &meta["structure"],
        ]
        .iter()
        .any(|observed| !observed.is_null())
    {
        add("observedOnly", None);
    }
    let has = |codes: &[&str]| found.iter().any(|(code, _)| codes.contains(code));
    // A workspace's `partial` is about its evidence, also when the page leaves apps out (#1941).
    let cut = labels["truncated"] == true && meta["workspace"].is_null();
    let explained = has(&CODES[1..CODES.len() - 1]) || cut;
    if unexplained && !has(&COVERAGE) || labels["partial"] == true && !explained {
        found.push(("coverageIncomplete", None));
    }
    found.sort_by_key(|(code, _)| CODES.iter().position(|known| known == code));
    found
        .into_iter()
        .map(|(code, count)| match count {
            Some(count) => json!({"code":code,"count":count}),
            None => json!({"code":code}),
        })
        .collect()
}

/// Whether anything in `value` rests on evidence that is not current.
fn stale(value: &Value) -> bool {
    match value {
        Value::Object(fields) => fields.iter().any(|(field, value)| match field.as_str() {
            "freshness" => value == "possiblyStale" || value == "stale",
            "projection" => !value.is_null(),
            "documentStatus" => value
                .as_object()
                .is_some_and(|counts| counts.values().any(|count| count != &json!(0))),
            "nextCall" => false,
            _ => stale(value),
        }),
        Value::Array(items) => items.iter().any(stale),
        _ => false,
    }
}

fn row(tag: &str, row: &mut Value, verdicts: &mut Vec<Value>) {
    match tag {
        "incoming_call" | "producerCalls" | "use" => {
            // A lookup key starts with its file's path, up to the first `::`.
            let named = row["path"].as_str().is_some_and(|path| {
                row["callerLookupKey"]
                    .as_str()
                    .and_then(|key| key.split_once("::"))
                    .is_some_and(|(file, _)| file == path)
            });
            if named {
                omit(row, &["path"]);
            }
            if row["inMacro"] == true {
                omit(row, &["expansion"]);
            }
        }
        "references" => omit(row, &["revisionId", "provenanceId"]),
        "declaration" => {
            if row["value"]["stableLookupKey"].is_string() {
                omit(&mut row["value"]["declaration"], &["syntaxId"]);
            }
        }
        "source_line" => {
            let line = row["startLine"].take();
            if row["endLine"] == line {
                omit(row, &["endLine"]);
            }
            omit(row, &["path", "startLine", "byteRange"]);
            row["line"] = line;
        }
        "handler" => keyed(row),
        "endpoint" => {
            if let Some(handler) = row.get_mut("handler") {
                keyed(handler);
            }
        }
        // The resolved endpoint names it.
        "endpoint_site" => omit(row, &["endpoint"]),
        "reference_module" => located(&mut row["value"]["identity"]),
        "reference_unresolved" => located(&mut row["value"]["source"]),
        "reference_production" | "reference_test" | "observed_user" => {
            for site in items(&mut row["value"]["sites"]) {
                omit(site, &["range", "provenanceId"]);
            }
        }
        "rule_instance" | "rule_test_only" => rule(row),
        "governance" => {
            // Paths of one layer share their verdicts: each names its entry.
            for path in items(&mut row["paths"]) {
                let Some(references) = path.get_mut("references") else {
                    continue;
                };
                if empty(references) {
                    continue;
                }
                let index = verdicts
                    .iter()
                    .position(|seen| seen == references)
                    .unwrap_or_else(|| {
                        verdicts.push(references.clone());
                        verdicts.len() - 1
                    });
                *references = json!(index);
            }
        }
        "configured_dependency" => {
            for end in ["source", "destination"] {
                row[end] = row[end]["name"].take();
            }
            for app in ["sourceApp", "destinationApp"] {
                row[app] = row[app].get("ordinal").cloned().unwrap_or(Value::Null);
            }
        }
        _ => {}
    }
}

/// A declaration with a stable key needs no syntax ID.
fn keyed(value: &mut Value) {
    if value["stableLookupKey"].is_string() {
        omit(value, &["syntaxId"]);
    }
}

/// A module is named by its path.
fn located(value: &mut Value) {
    if value.get("path").is_some_and(Value::is_string) {
        omit(value, &["sid"]);
    }
}

fn rule(row: &mut Value) {
    let target = row["target"].clone();
    // A role rule's target is one declaration of its file, which only its ID names.
    let declared = !empty(&row["constraints"])
        || row["evidence"].as_array().is_some_and(|evidence| {
            evidence
                .iter()
                .any(|site| site["kind"] == "declaration" && site["syntaxId"] == target["sid"])
        });
    if !declared && row["target"].is_object() {
        located(&mut row["target"]);
    }
    if row["destination"].is_object() {
        located(&mut row["destination"]);
    }
    for site in items(&mut row["evidence"]) {
        evidence(site, &target);
    }
    for constraint in items(&mut row["constraints"]) {
        if let Some(sites) = constraint.get_mut("evidence") {
            for site in items(sites) {
                evidence(site, &target);
            }
        }
    }
    if let Some(counts) = row.get_mut("kindCounts").and_then(Value::as_object_mut) {
        counts.retain(|_, count| count != &json!(0));
    }
    if let Some(summary) = row.get_mut("declarationGroups") {
        declaration_groups(summary);
    }
    if row["excepted"] == false {
        omit(row, &["excepted"]);
    }
    if row["omittedEvidence"] == 0 {
        omit(row, &["omittedEvidence"]);
    }
}

/// #1903: a rule instance's references by declaration. The section's page says where its groups
/// continue, and the row names their document and destination.
fn declaration_groups(summary: &mut Value) {
    for group in items(&mut summary["groups"]) {
        let owner = ["stableLookupKey", "syntaxId"]
            .iter()
            .map(|field| &group["declaration"][*field])
            .find(|key| key.is_string())
            .cloned();
        let mut slim = Map::new();
        if let Some(owner) = owner {
            slim.insert("owner".to_owned(), owner);
        }
        slim.insert("referenceCount".to_owned(), group["referenceCount"].take());
        let mut counts = group["kindCounts"].take();
        if let Some(counts) = counts.as_object_mut() {
            counts.retain(|_, count| count != &json!(0));
        }
        slim.insert("kindCounts".to_owned(), counts);
        *group = Value::Object(slim);
    }
    omit(
        summary,
        &[
            "groupLimit",
            "offset",
            "nextOffset",
            "omittedGroups",
            "referenceCount",
        ],
    );
    if summary["omittedReferences"] == 0 {
        omit(summary, &["omittedReferences"]);
    }
}

/// A rule's evidence sample: its line, its file unless it is the rule row's target, its owner
/// and target by their readable keys, and the reference as written.
fn evidence(site: &mut Value, target: &Value) {
    let Value::Object(mut site_fields) = site.take() else {
        return;
    };
    let mut take = |field: &str| site_fields.remove(field).unwrap_or(Value::Null);
    let (document, lines, range) = (take("document"), take("lines"), take("range"));
    let (owner, caller, reason) = (take("owner"), take("caller"), take("callerReason"));
    let (kind, syntax_id, callee) = (take("kind"), take("syntaxId"), take("target"));
    take("callId");
    let mut slim = Map::new();
    if lines["start"].is_null() {
        slim.insert("range".to_owned(), range);
    } else {
        slim.insert("line".to_owned(), lines["start"].clone());
    }
    if document["path"] != target["path"]
        && let Value::Object(document) = document
    {
        slim.extend(document);
    }
    let key = |value: &Value| {
        ["stableLookupKey", "displayKey", "syntaxId"]
            .iter()
            .map(|field| &value[*field])
            .find(|key| key.is_string())
            .cloned()
    };
    if let Some(owner) = key(&owner).or_else(|| key(&caller)) {
        slim.insert("owner".to_owned(), owner);
    } else {
        slim.insert("callerReason".to_owned(), reason);
        if syntax_id != target["sid"] {
            slim.insert("syntaxId".to_owned(), syntax_id);
        }
    }
    if let Some(callee) = key(&callee) {
        slim.insert("target".to_owned(), callee);
    }
    if !site_fields
        .get("relationKind")
        .is_some_and(Value::is_string)
    {
        slim.insert("kind".to_owned(), kind);
    }
    slim.extend(site_fields);
    *site = Value::Object(slim);
}

/// The section's own facts: one status with its counts, and no proof or explanation.
fn header(meta: &mut Value, verdicts: Vec<Value>) {
    let native = meta["native"].take();
    let direction = ["incoming", "outgoing"]
        .into_iter()
        .map(|direction| &native[direction])
        .find(|direction| direction.is_object());
    if let Some(direction) = direction {
        let mut summary = status(&direction["completeness"]);
        if let Some(bindings) = direction["completeness"].get("unprovenBindings") {
            summary["unprovenBindings"] = bindings.clone();
        }
        if let Some(candidates) = direction["completeness"]["gapCandidates"].as_array() {
            // The summary lists at most eight, and `causes` counts the documents of each cause.
            summary["gapCandidates"] = candidates
                .iter()
                .map(|row| {
                    let mut slim = json!({"path":row["path"],"line":row["line"],
                        "cause":row["cause"]});
                    if row["producerCall"] == true {
                        slim["producerCall"] = json!(true);
                    }
                    slim
                })
                .collect();
            let spelled: u64 = direction["completeness"]["causes"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|entry| {
                    ["name", "alias", "literal", "bounds"]
                        .iter()
                        .any(|cause| entry["cause"] == *cause)
                })
                .filter_map(|entry| entry["count"].as_u64())
                .sum();
            if spelled > candidates.len() as u64 {
                summary["gapCandidateCount"] = json!(spelled);
            }
        }
        for field in ["boundElsewhereOmitted", "pointsElsewhereOmitted"] {
            if direction[field].as_u64().is_some_and(|count| count > 0) {
                summary[field] = direction[field].clone();
            }
        }
        meta["completeness"] = summary;
        // #1966: beside the calls' status, which never counts these.
        if direction["uses"].is_object() {
            meta["uses"] = direction["uses"].clone();
        }
        // An endpoint's callees are its handler's; elsewhere the root is the resolved target.
        if !meta["endpoints"].is_null() {
            let root = &native["root"];
            let key = ["stableLookupKey", "symbolId"]
                .iter()
                .map(|field| &root[*field])
                .find(|key| key.is_string());
            meta["root"] = json!({"path":root["document"]["path"],"lookupKey":key});
        }
    }
    omit(meta, &["native", "referenceProvenance"]);
    if meta["referenceCoverage"]["gapDocuments"] == 0 {
        omit(meta, &["referenceCoverage"]);
    }
    for (_, header) in meta["references"].as_object_mut().into_iter().flatten() {
        if header.is_object() {
            *header = reference_header(header);
        }
    }
    let rules = &mut meta["rules"];
    if rules["rulesFile"]["path"].is_string() {
        rules["rulesFile"] = rules["rulesFile"]["path"].take();
    }
    if rules["check"].is_object() {
        let check = &mut rules["check"];
        omit(
            check,
            &[
                "apps",
                "noApp",
                "indexGeneration",
                "indexRevision",
                "rulesVersion",
                "partial",
            ],
        );
        // The others are fixed text, or are warning codes with their counts.
        if let Some(texts) = check["limitations"].as_array_mut() {
            texts.retain(|text| {
                text.as_str()
                    .and_then(crate::rules::limitation_codes)
                    .is_none()
            });
        }
        reported(check, &["unassignedFileCount", "partialFileCount"]);
        pending(check);
    }
    if rules["governance"].is_object() {
        omit(
            &mut rules["governance"],
            &[
                "indexGeneration",
                "indexRevision",
                "limitations",
                "rulesForVersion",
            ],
        );
        rules["governance"]["verdicts"] = Value::Array(verdicts);
    }
    if meta["endpoints"].is_object() {
        let endpoints = &mut meta["endpoints"];
        endpoints["query"] = json!({"extracted":endpoints["query"]["extracted"]});
        if let Some(handler) = endpoints["target"].get_mut("handler") {
            keyed(handler);
        }
    }
    if meta["source"].is_object() {
        let source = &mut meta["source"];
        source["path"] = source["document"]["path"].take();
        omit(source, &["contentHash", "document", "startLine", "endLine"]);
    }
    if meta["metrics"].is_object() {
        reported(&mut meta["metrics"], &["partialFileCount"]);
    }
}

fn status(completeness: &Value) -> Value {
    json!({"status":completeness["status"],"boundSites":completeness["boundSites"],
        "unprovenSites":completeness["unprovenSites"],
        "gapDocuments":completeness["gapDocuments"],"limits":completeness["limits"]})
}

fn reference_header(header: &Value) -> Value {
    let mut slim = status(&header["completeness"]);
    let mut limits: Vec<Value> = Vec::new();
    for code in [
        &header["completeness"]["limits"],
        &header["limitationCodes"],
    ]
    .into_iter()
    .filter_map(Value::as_array)
    .flatten()
    {
        if !limits.contains(code) {
            limits.push(code.clone());
        }
    }
    slim["limits"] = Value::Array(limits);
    for field in [
        "counts",
        "partialFileCount",
        "semanticDocumentStatus",
        "files",
        "fullDetailOnly",
    ] {
        if let Some(value) = header.get(field) {
            slim[field] = value.clone();
        }
    }
    reported(&mut slim, &["partialFileCount"]);
    pending(&mut slim);
    slim
}

/// Leave out the listed counters when they are zero.
fn reported(value: &mut Value, counters: &[&str]) {
    for counter in counters {
        if value[*counter] == 0 {
            omit(value, &[counter]);
        }
    }
}

/// Keep only the states some document's semantic evidence is in.
fn pending(header: &mut Value) {
    if let Some(states) = header
        .get_mut("semanticDocumentStatus")
        .and_then(Value::as_object_mut)
    {
        states.retain(|_, count| count != &json!(0));
    }
}

/// Write the values that the page's rows share once, over rows that are already short: first
/// the source set and language of the keys, so that a target or a source is shared as the
/// rows have it, then the fields of each row type, then the types.
fn share(rows: &mut [Value]) -> Map<String, Value> {
    let mut defaults = Map::new();
    let mut sets = Vec::new();
    rows.iter()
        .for_each(|row| source_sets(&row["row"], &mut sets));
    for field in ["sourceSetId", "language"] {
        // A page of one source set names none.
        if field == "sourceSetId" && sets.len() < 2 {
            each_key(rows, field, &mut |key| {
                key.remove(field);
            });
            continue;
        }
        // A reader gives the default to every key without the field, so each must have one.
        let (mut counts, mut absent): (Vec<(Value, usize)>, bool) = (Vec::new(), false);
        each_key(rows, field, &mut |key| match key.get(field) {
            Some(value) => match counts.iter_mut().find(|(seen, _)| seen == value) {
                Some((_, count)) => *count += 1,
                None => counts.push((value.clone(), 1)),
            },
            None => absent = true,
        });
        let most = counts.iter().map(|(_, count)| *count).max().unwrap_or(0);
        if absent || most < 2 {
            continue;
        }
        let Some((shared, _)) = counts.into_iter().find(|(_, count)| *count == most) else {
            continue;
        };
        each_key(rows, field, &mut |key| {
            if key.get(field) == Some(&shared) {
                key.remove(field);
            }
        });
        defaults.insert(field.to_owned(), shared);
    }
    for (tags, at, fields) in SHARED {
        let objects = rows
            .iter_mut()
            .filter(|row| tags.iter().any(|tag| row["type"] == *tag))
            .filter_map(|row| row.pointer_mut(at).and_then(Value::as_object_mut))
            .collect();
        hoist_defaults(objects, fields, &mut defaults);
    }
    hoist_defaults(
        rows.iter_mut().filter_map(Value::as_object_mut).collect(),
        &["type"],
        &mut defaults,
    );
    defaults
}

/// The fields each row type shares, by the place in the row that has them.
const SHARED: &[(&[&str], &str, &[&str])] = &[
    (&["incoming_call"], "/row", INCOMING_DEFAULTS),
    (&["outgoing_call"], "/row", OUTGOING_DEFAULTS),
    (
        &["declaration"],
        "/row/value",
        &["evidenceTier", "freshness"],
    ),
    (
        &["declaration"],
        "/row/value/declaration",
        &["kind", "role"],
    ),
    // An edge's source or target is often the selected file on every row of its view.
    (
        &["reference_production"],
        "/row/value",
        &["evidenceTier", "freshness", "source", "target"],
    ),
    (
        &["reference_test"],
        "/row/value",
        &["evidenceTier", "freshness", "source", "target"],
    ),
    (
        &["observed_user"],
        "/row/value",
        &["evidenceTier", "freshness", "source", "target"],
    ),
    (
        &["reference_unresolved"],
        "/row/value",
        &["freshness", "source"],
    ),
    (&["membership"], "/row", &["app", "layer", "freshness"]),
    (&["reference_group"], "/row", &["view"]),
    (&["incoming_call", "use"], "/row", &["bindingMatch"]),
    (&["use"], "/row", &["callerRole", "evidenceTier"]),
    (&["declaration"], "/row", &["path"]),
    (&["metric"], "/row", &["path", "kind", "role"]),
    (&["source_line"], "/row", &["evidenceTier"]),
    (
        &["rule_instance", "rule_test_only"],
        "/row",
        &[
            "rule",
            "status",
            "sourceLayer",
            "destinationLayer",
            "target",
        ],
    ),
];

/// Every source set the rows name, a producer reference's documents included.
fn source_sets(value: &Value, sets: &mut Vec<Value>) {
    match value {
        Value::Object(fields) => {
            for (field, value) in fields {
                match field.as_str() {
                    "nextCall" => {}
                    "sourceSetId" => {
                        if !sets.contains(value) {
                            sets.push(value.clone());
                        }
                    }
                    _ => source_sets(value, sets),
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|item| source_sets(item, sets)),
        _ => {}
    }
}

/// Visit each key in the rows that a default `field` applies to: an object that names a
/// document, module or package by its `path` or `package`, or a caller by its lookup key. A
/// `nextCall`, a producer reference (whose documents are closed keys) and the rows that are
/// about a language keep theirs, and a package's evidence is a manifest, without a language.
fn each_key(rows: &mut [Value], field: &str, visit: &mut impl FnMut(&mut Map<String, Value>)) {
    fn walk(value: &mut Value, skip: &str, visit: &mut impl FnMut(&mut Map<String, Value>)) {
        match value {
            Value::Object(fields) => {
                if ["path", "package", "callerLookupKey"]
                    .iter()
                    .any(|name| fields.get(*name).is_some_and(Value::is_string))
                {
                    visit(fields);
                }
                for (name, value) in fields {
                    if name != "nextCall" && name != skip {
                        walk(value, skip, visit);
                    }
                }
            }
            Value::Array(items) => items.iter_mut().for_each(|item| walk(item, skip, visit)),
            _ => {}
        }
    }
    for row in rows {
        let tag = row["type"].as_str().unwrap_or_default();
        if ["references", "language", "workspace_status", "app"].contains(&tag) {
            continue;
        }
        let package = ["reference_external_package", "rule_external_package"].contains(&tag);
        let skip = if package && field == "language" {
            "evidence"
        } else {
            ""
        };
        walk(&mut row["row"], skip, visit);
    }
}

/// Remove each field that reports nothing, unless the page has a default for it. A
/// ready-made `nextCall` and the `list` marker stay whole, and a reference site's freshness
/// is written only where it differs from its edge's.
fn clean(value: &mut Value, defaults: &Map<String, Value>) {
    match value {
        Value::Object(fields) => {
            for (field, value) in fields.iter_mut() {
                match field.as_str() {
                    "nextCall" | "list" => {}
                    "sites" => {
                        for site in items(value) {
                            let freshness = site.get("freshness").cloned();
                            clean(site, defaults);
                            if let Some(freshness) = freshness {
                                site["freshness"] = freshness;
                            }
                        }
                    }
                    _ => clean(value, defaults),
                }
            }
            fields.retain(|field, value| {
                defaults.contains_key(field)
                    || if QUIET.iter().any(|(known, _)| known == field) {
                        !quiet(field, value)
                    } else {
                        !empty(value)
                    }
            });
        }
        Value::Array(items) => items.iter_mut().for_each(|item| clean(item, defaults)),
        _ => {}
    }
}

fn quiet(field: &str, value: &Value) -> bool {
    QUIET
        .iter()
        .any(|(known, quiet)| *known == field && value == quiet)
}

fn empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Array(items) => items.is_empty(),
        Value::Object(fields) => fields.is_empty(),
        _ => false,
    }
}

fn omit(value: &mut Value, fields: &[&str]) {
    if let Some(value) = value.as_object_mut() {
        for field in fields {
            value.remove(*field);
        }
    }
}

fn items(value: &mut Value) -> impl Iterator<Item = &mut Value> {
    value.as_array_mut().into_iter().flatten()
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    fn key(path: &str, set: &str, language: &str) -> Value {
        json!({"path":path,"sourceSetId":set,"language":language})
    }

    /// The short section of `rows`, each `(type, row)`.
    fn short(rows: &[(&str, Value)]) -> Value {
        let rows: Vec<Value> = rows
            .iter()
            .map(|(tag, row)| json!({"type":tag,"row":row}))
            .collect();
        let mut section = json!({"rows":rows,"meta":{"labels":{"warnings":[],"partial":false}}});
        super::section(&mut section, &[]);
        section
    }

    fn edge(source: Value, target: Value) -> Value {
        json!({"view":"in","value":{"source":source,"target":target,"sites":[],
            "evidenceTier":"syntax","freshness":"fresh"}})
    }

    /// A page of two source sets names both, although every row shares its target.
    #[test]
    fn a_shared_target_of_another_source_set_keeps_both_named() {
        let target = key("b/src/b.rs", "b", "rust");
        let page = short(&[
            (
                "reference_production",
                edge(key("a/1.rs", "a", "rust"), target.clone()),
            ),
            (
                "reference_production",
                edge(key("a/2.rs", "a", "rust"), target),
            ),
        ]);
        let defaults = &page["meta"]["defaults"];
        assert_eq!(defaults["sourceSetId"], "a", "{page}");
        assert_eq!(defaults["language"], "rust");
        assert_eq!(
            defaults["target"],
            json!({"path":"b/src/b.rs","sourceSetId":"b"})
        );
        assert_eq!(
            page["rows"][1]["row"]["value"],
            json!({"source":{"path":"a/2.rs"}})
        );
    }

    /// A producer reference's own keys count as a source set of the page.
    #[test]
    fn a_producer_reference_of_another_source_set_counts() {
        let call = |path: &str| {
            let mut row = key(path, "a", "rust");
            row["callerLookupKey"] = json!(format!("{path}::run"));
            row["calleeText"] = json!("target");
            row
        };
        let reference = json!({"document":key("b.rs", "b", "rust"),"use":"import"});
        let page = short(&[
            ("incoming_call", call("a.rs")),
            ("incoming_call", call("c.rs")),
            ("references", reference.clone()),
        ]);
        assert_eq!(page["meta"]["defaults"]["sourceSetId"], "a", "{page}");
        assert_eq!(
            page["rows"][0]["row"],
            json!({"callerLookupKey":"a.rs::run"})
        );
        assert_eq!(page["rows"][2]["row"], reference);
        let page = short(&[("incoming_call", call("a.rs")), ("references", reference)]);
        // One key alone shares nothing.
        assert!(
            page["meta"]["defaults"].get("sourceSetId").is_none(),
            "{page}"
        );
        assert_eq!(page["rows"][0]["row"]["sourceSetId"], "a");
    }

    /// Only a key takes a default, so only a key gives its value up; and a default needs a
    /// value on every key.
    #[test]
    fn only_keys_share_their_language_and_source_set() {
        let selector = json!({"npm_scope":"@scope","language":"typescript"});
        let path = |path: &str| {
            json!({"path":path,"language":"typescript",
            "access":[{"rule":"one","select":[selector.clone()]}]})
        };
        let page = short(&[("governance", json!({"paths":[path("a.ts"), path("b.ts")]}))]);
        assert_eq!(page["meta"]["defaults"]["language"], "typescript", "{page}");
        let paths = &page["rows"][0]["row"]["paths"];
        assert!(paths[0].get("language").is_none(), "{page}");
        assert_eq!(paths[0]["access"][0]["select"][0], selector);

        let page = short(&[
            ("membership", key("a.rs", "a", "rust")),
            ("membership", key("b.rs", "a", "rust")),
            (
                "handler",
                json!({"path":"c.js","stableLookupKey":"c.js::h"}),
            ),
        ]);
        assert!(
            page["meta"]
                .get("defaults")
                .is_none_or(|defaults| { defaults.get("language").is_none() })
        );
        assert_eq!(page["rows"][0]["row"]["language"], "rust", "{page}");
        // The manifest that declares a package has no language, and takes none.
        let package = |name: &str| {
            json!({"identity":{"package":name,"sourceSetId":"a","language":"rust"},
            "evidence":[{"path":"Cargo.toml","sourceSetId":"a"}]})
        };
        let page = short(&[
            ("rule_external_package", package("one")),
            ("rule_external_package", package("two")),
        ]);
        assert_eq!(page["meta"]["defaults"]["language"], "rust", "{page}");
        assert!(page["meta"]["defaults"].get("sourceSetId").is_none());
        assert_eq!(
            page["rows"][0]["row"]["evidence"],
            json!([{"path":"Cargo.toml"}])
        );
    }

    /// Unresolved rows share their source as they show it, without its internal ID.
    #[test]
    fn a_shared_source_has_no_internal_id() {
        let unresolved = |spelling: &str| {
            let mut source = key("web/app.js", "a", "javascript");
            source["sid"] = json!("sid:v1:0");
            json!({"value":{"source":source,"site":{"line":1,"spelling":spelling},
                "freshness":"fresh"}})
        };
        let page = short(&[
            ("reference_unresolved", unresolved("./a.js")),
            ("reference_unresolved", unresolved("./b.js")),
        ]);
        assert_eq!(
            page["meta"]["defaults"]["source"],
            json!({"path":"web/app.js"}),
            "{page}"
        );
    }

    /// A lookup key is split at its first `::`, so a file with one in its path is written.
    #[test]
    fn a_path_that_a_key_does_not_give_stays() {
        for (path, kept) in [("src/a.rs", false), ("src/a::b.rs", true)] {
            let mut row = key(path, "a", "rust");
            row["callerLookupKey"] = json!(format!("{path}::run"));
            let page = short(&[("incoming_call", row)]);
            assert_eq!(page["rows"][0]["row"].get("path").is_some(), kept, "{page}");
        }
    }
}
