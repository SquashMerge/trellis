//! Compact wire rows over the validated, page-local projection. Keep navigation and
//! status inline when dropping the evidence tables that full rows refer to.
use crate::{mcp::projection, semantic_records::Freshness};
use anyhow::{Context, Result};
use serde_json::{Map, Value, json};

const PROOF_FIELDS: &[&str] = &[
    "basis",
    "basisRef",
    "binding",
    "contentHash",
    "dependencyHash",
    "derivedFrom",
    "evidenceKind",
    "historicalContentHash",
    "historicalDispatch",
    "historicalExternalTargets",
    "historicalFreshness",
    "historicalJoin",
    "historicalResolution",
    "historicalTargets",
    "nativeRevisionId",
    "projection",
    "provenanceId",
    "revisionId",
    "semanticBasisRef",
    "staleBecause",
];

/// Call row fields a page writes once in `meta.defaults` (#1672). The binding outcome
/// (`bindingMatch`, or an outgoing call's `disposition`) and the location stay on each row.
const INCOMING_DEFAULTS: &[&str] = &[
    "callerRole",
    "calleeText",
    "disposition",
    "boundaryReason",
    "evidenceTier",
    "freshness",
];
/// An outgoing call's `path` is its owner's, the section root's file, on every row.
const OUTGOING_DEFAULTS: &[&str] = &["path", "boundaryReason", "evidenceTier", "freshness"];
/// Declaration and reference fields hoisted the same way, at their row's value.
const DECLARATION_DEFAULTS: &[&str] = &["evidenceTier", "freshness"];
/// An edge's `source` or `target` is often the selected file on every row of its view.
const EDGE_DEFAULTS: &[&str] = &["evidenceTier", "freshness", "source", "target"];
/// An unresolved row has no target and no evidence tier: only fields it carries default.
const UNRESOLVED_DEFAULTS: &[&str] = &["freshness", "source"];

pub(super) fn page(rows: &mut [Value], meta: &mut Value) -> Result<()> {
    let documents = meta["native"]
        .as_object_mut()
        .and_then(|native| native.remove("documents"))
        .unwrap_or(Value::Null);
    let root = meta["native"]["root"]["symbolId"].clone();
    for row in rows.iter_mut() {
        project_row(row, &documents, &root, &mut meta["rules"])?;
    }
    // #1672: values the page's rows share are written once.
    let mut defaults = Map::new();
    // Keys first: a row is a key by its `path`, which an outgoing call's row then defaults.
    identity_defaults(rows, &mut defaults);
    hoist(
        rows,
        "incoming_call",
        "/row",
        INCOMING_DEFAULTS,
        &mut defaults,
    );
    hoist(
        rows,
        "outgoing_call",
        "/row",
        OUTGOING_DEFAULTS,
        &mut defaults,
    );
    hoist(
        rows,
        "declaration",
        "/row/value",
        DECLARATION_DEFAULTS,
        &mut defaults,
    );
    hoist(
        rows,
        "declaration",
        "/row/value/declaration",
        &["kind", "role"],
        &mut defaults,
    );
    for tag in ["reference_production", "reference_test", "observed_user"] {
        hoist(rows, tag, "/row/value", EDGE_DEFAULTS, &mut defaults);
    }
    hoist(
        rows,
        "reference_unresolved",
        "/row/value",
        UNRESOLVED_DEFAULTS,
        &mut defaults,
    );
    hoist(
        rows,
        "membership",
        "/row",
        &["app", "layer", "freshness"],
        &mut defaults,
    );
    hoist(rows, "reference_group", "/row", &["view"], &mut defaults);
    if !defaults.is_empty() {
        meta["defaults"] = Value::Object(defaults);
    }
    omit(
        &mut meta["native"],
        &[
            "coverage",
            "provenance",
            "semanticBases",
            "semanticDocuments",
        ],
    );
    if let Some(incoming) = meta["native"].get_mut("incoming") {
        omit(incoming, &["scopeCoverage"]);
    }
    omit(&mut meta["rules"], &["semanticBases"]);
    if let Some(check) = meta["rules"].get_mut("check") {
        summarize_partial_files(check);
    }
    if let Some(headers) = meta["references"].as_object_mut() {
        for header in headers.values_mut() {
            summarize_partial_files(header);
            limitation_codes(header);
        }
    }
    if let Some(structure) = meta.get_mut("structure") {
        for package in items(&mut structure["externalPackages"]) {
            for evidence in items(&mut package["evidence"]) {
                omit(evidence, PROOF_FIELDS);
            }
        }
    }
    for warning in items(&mut meta["labels"]["warnings"]) {
        omit(warning, &["provenanceId"]);
    }
    if let Some(target) = meta["endpoints"].get_mut("target") {
        endpoint(target);
    }
    Ok(())
}

/// #1700: compact `trellis_incoming_calls` and `trellis_outgoing_calls` rows, the same rows as
/// an Explore section's `tag` rows: each full call DTO in `rows` (an incoming one with its
/// `callerLookupKey`) is slimmed by [`call`] against the answer's `documents` table and root,
/// and the values the rows share go once in the returned defaults, as [`page`] writes them.
pub(in crate::mcp) fn call_rows(
    rows: Vec<Value>,
    tag: &str,
    documents: &Value,
    root: &Value,
) -> Result<(Vec<Value>, Map<String, Value>)> {
    let mut tagged = rows
        .into_iter()
        .map(|row| json!({"type":tag,"row":row}))
        .collect::<Vec<_>>();
    for row in &mut tagged {
        call(&mut row["row"], documents, root)?;
    }
    let mut defaults = Map::new();
    identity_defaults(&mut tagged, &mut defaults);
    let fields = if tag == "incoming_call" {
        INCOMING_DEFAULTS
    } else {
        OUTGOING_DEFAULTS
    };
    hoist(&mut tagged, tag, "/row", fields, &mut defaults);
    let rows = tagged
        .into_iter()
        .map(|mut row| row["row"].take())
        .collect();
    Ok((rows, defaults))
}

fn project_row(
    tagged: &mut Value,
    documents: &Value,
    root: &Value,
    rules: &mut Value,
) -> Result<()> {
    let tag = tagged["type"].as_str().unwrap_or_default().to_owned();
    let row = &mut tagged["row"];
    match tag.as_str() {
        "workspace_status" | "no_app" | "metric" | "reference_group" => {}
        "language" => {
            if let Some(fields) = row.as_object_mut() {
                fields
                    .retain(|key, _| ["language", "coverage", "semantic"].contains(&key.as_str()));
            }
            if let Some(fields) = row["semantic"].as_object_mut() {
                fields.retain(|key, _| {
                    ["available", "freshness", "documentStatus"].contains(&key.as_str())
                });
            }
        }
        "app" => {
            if let Some(fields) = row["app"].as_object_mut() {
                fields.retain(|key, _| {
                    [
                        "name",
                        "kind",
                        "manifest",
                        "roots",
                        "entries",
                        "languages",
                        "fileCount",
                    ]
                    .contains(&key.as_str())
                });
            }
        }
        "declaration" => {
            flatten_document(row, documents)?;
            let value = &mut row["value"];
            retain_evidence_status(value);
            omit(value, &["doc", "displayKey"]);
            omit(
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
        }
        "incoming_call" | "outgoing_call" => call(row, documents, root)?,
        "references" => {}
        "producerCalls" => *row = projection::compact_producer_call(row),
        // #1672: a member names its app and layer; their identities are full-only.
        "membership" => {
            flatten_document(row, documents)?;
            row["app"] = row["app"]["app"]["name"].clone();
            row["layer"] = row["layer"]["name"].clone();
            mark_fresh(row);
        }
        "reference_module" => {
            omit(&mut row["value"], PROOF_FIELDS);
            mark_fresh(&mut row["value"]);
        }
        "reference_external_package" => package(&mut row["value"]),
        "rule_external_package" => package(row),
        "reference_production" | "reference_test" | "observed_user" => {
            // #1672: the edge's source and target name the file; a member target its name.
            omit(row, &["file"]);
            if let Some(target) = row.get_mut("target") {
                member(target);
            }
            let edge = &mut row["value"];
            let mut freshness = aggregate_freshness(edge);
            let mut sites: Vec<Value> = edge["sites"].as_array().cloned().unwrap_or_default();
            for site in &mut sites {
                freshness = freshness.max(reference_site(site, &edge["target"]));
            }
            for site in &mut sites {
                if site["freshness"] == json!(freshness) {
                    omit(site, &["freshness"]);
                }
            }
            if edge.get("sites").is_some() {
                edge["sites"] = Value::Array(sites);
            }
            // A module end is named by its path; its syntax ID is full-only. Zero relation
            // kind counts are left out.
            for end in ["source", "target"] {
                if edge[end]["path"].is_string() {
                    omit(&mut edge[end], &["sid"]);
                }
            }
            if let Some(counts) = edge.get_mut("kindCounts").and_then(Value::as_object_mut) {
                counts.retain(|_, count| count != &json!(0));
            }
            omit(edge, &["projection"]);
            edge["freshness"] = json!(freshness);
        }
        "reference_unresolved" => {
            omit(row, &["file"]);
            let value = &mut row["value"];
            let freshness = reference_site(&mut value["site"], &Value::Null);
            omit(&mut value["site"], &["freshness"]);
            value["freshness"] = json!(freshness);
            value["disposition"] = json!("unresolved");
        }
        "rule_instance" | "rule_test_only" => rule_instance(row),
        "governance" => {
            // All governance rows in an attempt share a configuration and policy header.
            let paths = row["paths"].take();
            if rules.get("governance").is_none() {
                omit(row, &["paths", "rulesFile"]);
                rules["governance"] = row.take();
            }
            *row = json!({"paths":paths,"freshness":"fresh"});
        }
        "endpoint" => endpoint(row),
        "endpoint_site" => mark_fresh(&mut row["site"]),
        "source_line" => {
            retain_evidence_status(row);
            omit(row, &["contentHash"]);
        }
        "handler" | "configured_dependency" | "rule_unassigned" => mark_fresh(row),
        _ => unreachable!("closed Explore row tag"),
    }
    Ok(())
}

/// #1672: a compact call row keeps what an agent acts on, its location, the caller's key and
/// the binding outcome. IDs and byte ranges are full-only, and the values every row of a page
/// shares are written once in `meta.defaults` by [`hoist`].
fn call(row: &mut Value, documents: &Value, root: &Value) -> Result<()> {
    let source = row.take();
    let document = document_at(&source["doc"], documents)?;
    let declared = &source["binding"]["declaredTarget"];
    // Only expose an internal document for a target the reader could locate.
    // The call's disposition, boundary and freshness still qualify that target.
    let target = match declared["kind"].as_str() {
        Some("internal") if source["targetId"].is_string() => Some(json!({"kind":"internal",
            "syntaxId":source["targetId"],"document":declared["document"]})),
        Some("external") if source["disposition"] == "external" => Some(declared.clone()),
        _ => None,
    };
    let mut slim = located(document, source["lines"]["start"].clone());
    for field in [
        "callerLookupKey",
        "callerRole",
        "inClosure",
        "calleeText",
        "bindingMatch",
        "disposition",
        "boundaryReason",
        "evidenceTier",
        "freshness",
    ] {
        if let Some(value) = source.get(field) {
            slim.insert(field.to_owned(), value.clone());
        }
    }
    if source["calleeTextTruncated"] == true {
        slim.insert("calleeTextTruncated".to_owned(), json!(true));
    }
    let identified = target.is_some();
    // A target that is the section's root is the root: `meta.native.root` names it.
    match target {
        Some(target) if target["syntaxId"] == *root => {}
        Some(mut target) => {
            flatten_document(&mut target, documents)?;
            slim.insert("target".to_owned(), target);
        }
        None if source["targetId"].is_string() && source["targetId"] != *root => {
            slim.insert("targetId".to_owned(), source["targetId"].clone());
        }
        None => {}
    }
    // Name hints help locate a call the reader could not bind; a bound target needs none.
    if let Some(hints) = source.get("nativeCandidates")
        && !identified
    {
        let mut items = Vec::new();
        for hint in hints["items"].as_array().into_iter().flatten() {
            let mut slim = located(document_at(&hint["doc"], documents)?, Value::Null);
            slim.remove("line");
            slim.insert("syntaxId".to_owned(), hint["syntaxId"].clone());
            slim.insert("name".to_owned(), hint["name"].clone());
            items.push(Value::Object(slim));
        }
        slim.insert(
            "nativeCandidates".to_owned(),
            json!({"items":items,"omitted":hints["omitted"],"complete":hints["complete"]}),
        );
    }
    *row = Value::Object(slim);
    Ok(())
}

/// A compact row's location: its path and line, with the document's source set and
/// language for [`identity_defaults`] to share.
fn located(document: &Value, line: Value) -> Map<String, Value> {
    let mut row = Map::new();
    row.insert("path".to_owned(), document["path"].clone());
    row.insert("line".to_owned(), line);
    row.insert("sourceSetId".to_owned(), document["sourceSetId"].clone());
    row.insert("language".to_owned(), document["language"].clone());
    row
}

/// Replace a nested `document` key with its path, keeping its source set and language
/// until [`identity_defaults`] leaves out the shared ones.
fn flatten_document(value: &mut Value, documents: &Value) -> Result<()> {
    let Some(fields) = value.as_object_mut() else {
        return Ok(());
    };
    let document = match fields.remove("document") {
        Some(document) if document.is_object() => document,
        Some(_) | None => match fields.remove("doc") {
            Some(doc) => document_at(&doc, documents)?.clone(),
            None => return Ok(()),
        },
    };
    for field in ["path", "sourceSetId", "language"] {
        fields.insert(field.to_owned(), document[field].clone());
    }
    Ok(())
}

fn document_at<'a>(doc: &Value, documents: &'a Value) -> Result<&'a Value> {
    doc.as_u64()
        .and_then(|index| usize::try_from(index).ok())
        .and_then(|index| documents.get(index))
        .and_then(|entry| entry.get("document"))
        .context("store_unavailable: Explore document reference absent")
}

/// #1672: hoist the `tag` rows' listed fields (at `at` inside the tagged row) into
/// `defaults`, as [`super::super::projection::hoist_defaults`] does.
fn hoist(
    rows: &mut [Value],
    tag: &str,
    at: &str,
    fields: &[&str],
    defaults: &mut Map<String, Value>,
) {
    let objects = rows
        .iter_mut()
        .filter(|row| row["type"] == tag)
        .filter_map(|row| row.pointer_mut(at).and_then(Value::as_object_mut))
        .collect();
    super::super::projection::hoist_defaults(objects, fields, defaults);
}

/// #1672: a compact reference site keeps its line, relation, spelling, mapping and owner
/// key (stable key, or syntax ID without one), and its target's syntax ID and line, with
/// the target's path only when it is not the edge's target. Returns its freshness.
fn reference_site(site: &mut Value, edge_target: &Value) -> Freshness {
    let freshness = aggregate_freshness(site);
    let source = site.take();
    let mut slim = Map::new();
    slim.insert("line".to_owned(), source["lines"]["start"].clone());
    for field in ["relationKind", "spelling", "mapping"] {
        slim.insert(field.to_owned(), source[field].clone());
    }
    if source[crate::references::RECOVERED_DISPLAY_SITE].is_object() {
        for field in ["range", "provenanceId", "origin"] {
            if let Some(value) = source.get(field) {
                slim.insert(field.to_owned(), value.clone());
            }
        }
    }
    let owner = &source["owner"];
    let key = if owner["stableLookupKey"].is_string() {
        &owner["stableLookupKey"]
    } else if owner["syntaxId"].is_string() {
        &owner["syntaxId"]
    } else {
        &source["ownerSyntaxId"]
    };
    slim.insert("ownerLookupKey".to_owned(), key.clone());
    let target = &source["target"];
    if target.is_object() {
        let mut slim_target = Map::new();
        slim_target.insert("syntaxId".to_owned(), target["syntaxId"].clone());
        slim_target.insert("line".to_owned(), target["lines"]["start"].clone());
        if target["document"]["path"] != edge_target["path"] {
            for field in ["path", "sourceSetId", "language"] {
                slim_target.insert(field.to_owned(), target["document"][field].clone());
            }
        }
        slim.insert("target".to_owned(), Value::Object(slim_target));
    }
    if !source["targetReason"].is_null() {
        slim.insert("targetReason".to_owned(), source["targetReason"].clone());
    }
    slim.insert("freshness".to_owned(), json!(freshness));
    *site = Value::Object(slim);
    freshness
}

/// A compact member reference: its kind and name (#1672).
fn member(target: &mut Value) {
    let name = match target["kind"].as_str() {
        Some("layer") => target["layer"]["name"].clone(),
        Some("app") => target["app"]["app"]["name"].clone(),
        _ => return,
    };
    *target = json!({"kind":target["kind"],"name":name});
}

/// #1672: the document and identity keys of a compact row whose `sourceSetId` and
/// `language` the page shares: at these places, an object with a `path` or `package`.
/// Nothing else in a row is touched, so a ready-made `nextCall` and the checker,
/// governance and endpoint rows keep their keys whole.
fn identity_keys(tagged: &Value) -> Vec<String> {
    let row = &tagged["row"];
    let each = |array: &Value, prefix: &str, suffix: &str| -> Vec<String> {
        (0..array.as_array().map_or(0, Vec::len))
            .map(|index| format!("{prefix}/{index}{suffix}"))
            .collect()
    };
    let mut keys: Vec<String> = match tagged["type"].as_str().unwrap_or_default() {
        "incoming_call" | "outgoing_call" => {
            let mut keys = vec!["/row".to_owned(), "/row/target".to_owned()];
            keys.extend(each(
                &row["nativeCandidates"]["items"],
                "/row/nativeCandidates/items",
                "",
            ));
            keys
        }
        "declaration" | "membership" => vec!["/row".to_owned()],
        "reference_module" | "reference_external_package" => {
            vec!["/row/value/identity".to_owned()]
        }
        "reference_production" | "reference_test" | "observed_user" => {
            let mut keys = vec![
                "/row/value/source".to_owned(),
                "/row/value/target".to_owned(),
            ];
            keys.extend(each(&row["value"]["sites"], "/row/value/sites", "/target"));
            keys
        }
        // An external target; a native group's end is no document key.
        "reference_group" => vec!["/row/target".to_owned()],
        "reference_unresolved" => vec![
            "/row/value/source".to_owned(),
            "/row/value/site/target".to_owned(),
        ],
        _ => Vec::new(),
    };
    keys.retain(|pointer| {
        tagged
            .pointer(pointer)
            .is_some_and(|key| key.get("path").is_some() || key.get("package").is_some())
    });
    keys
}

/// #1672: the most common `sourceSetId` and the most common `language` of the page's
/// [`identity_keys`] go once in `defaults` (the first such value on a tie) when two or more
/// keys share it, and the keys that have them leave them out.
fn identity_defaults(rows: &mut [Value], defaults: &mut Map<String, Value>) {
    let keys: Vec<Vec<String>> = rows.iter().map(identity_keys).collect();
    for field in ["sourceSetId", "language"] {
        let mut counts: Vec<(Value, usize)> = Vec::new();
        for (row, pointers) in rows.iter().zip(&keys) {
            for pointer in pointers {
                if let Some(value) = row.pointer(pointer).and_then(|key| key.get(field)) {
                    match counts.iter_mut().find(|(seen, _)| seen == value) {
                        Some((_, count)) => *count += 1,
                        None => counts.push((value.clone(), 1)),
                    }
                }
            }
        }
        let Some(most) = counts.iter().map(|(_, count)| *count).max() else {
            continue;
        };
        if most < 2 {
            continue;
        }
        let Some((default, _)) = counts.into_iter().find(|(_, count)| *count == most) else {
            continue;
        };
        for (row, pointers) in rows.iter_mut().zip(&keys) {
            for pointer in pointers {
                if let Some(key) = row.pointer_mut(pointer).and_then(Value::as_object_mut)
                    && key.get(field) == Some(&default)
                {
                    key.remove(field);
                }
            }
        }
        defaults.insert(field.to_owned(), default);
    }
}

/// #1672: compact reference headers give each limitation as a short code.
fn limitation_codes(header: &mut Value) {
    let Some(fields) = header.as_object_mut() else {
        return;
    };
    if let Some(Value::Array(texts)) = fields.remove("limitations") {
        let codes: Vec<Value> = texts
            .into_iter()
            .map(|text| {
                text.as_str()
                    .and_then(crate::references::limitation_code)
                    .map_or(text.clone(), |code| json!(code))
            })
            .collect();
        fields.insert("limitationCodes".to_owned(), Value::Array(codes));
    }
}

fn package(row: &mut Value) {
    for evidence in items(&mut row["evidence"]) {
        omit(evidence, PROOF_FIELDS);
    }
    mark_fresh(row);
}

fn rule_instance(row: &mut Value) {
    let mut freshness = aggregate_freshness(row);
    for evidence in items(&mut row["evidence"]) {
        freshness = freshness.max(location(evidence));
    }
    for constraint in items(&mut row["constraints"]) {
        freshness = freshness.max(aggregate_freshness(constraint));
        omit(constraint, &["projection"]);
        if let Some(evidence) = constraint.get_mut("evidence") {
            for site in items(evidence) {
                freshness = freshness.max(location(site));
            }
        }
    }
    omit(row, &["projection"]);
    row["freshness"] = json!(freshness);
}

fn endpoint(value: &mut Value) {
    mark_fresh(value);
    if let Some(handler) = value.get_mut("handler") {
        mark_fresh(handler);
    }
    if let Some(sites) = value.get_mut("callSites") {
        items(sites).for_each(mark_fresh);
    }
}

fn retain_evidence_status(value: &mut Value) {
    let mut evidence = value["evidence"].take();
    omit(value, &["evidence"]);
    value["evidenceTier"] = evidence["evidenceTier"].take();
    value["freshness"] = evidence["freshness"].take();
}

fn location(value: &mut Value) -> Freshness {
    let freshness = aggregate_freshness(value);
    omit(value, PROOF_FIELDS);
    value["freshness"] = json!(freshness);
    freshness
}

fn aggregate_freshness(value: &Value) -> Freshness {
    match value["freshness"].as_str() {
        Some("stale") => Freshness::Stale,
        Some("possiblyStale") => Freshness::PossiblyStale,
        _ if !value["projection"].is_null() => Freshness::PossiblyStale,
        _ => Freshness::Fresh,
    }
}

fn summarize_partial_files(header: &mut Value) {
    if let Some(fields) = header.as_object_mut()
        && let Some(files) = fields.remove("partialFiles")
        && let Some(files) = files.as_array()
    {
        fields.insert("partialFileCount".to_owned(), json!(files.len()));
    }
}

fn mark_fresh(value: &mut Value) {
    if let Some(row) = value.as_object_mut() {
        row.insert("freshness".to_owned(), json!("fresh"));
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
    use serde_json::{Map, Value, json};

    /// #1672: keys of two source sets and three languages, nested in targets, hints and
    /// sites, restore exactly from `meta.defaults`; a checker row and its `nextCall` are
    /// never touched.
    #[test]
    fn identity_defaults_restore_mixed_keys_and_leave_next_calls_whole() {
        let key = |path: &str, set: &str, language: &str| json!({"path":path,"sourceSetId":set,"language":language});
        let call = |path: &str, set: &str, language: &str, target: Value| {
            let mut row = key(path, set, language);
            row["line"] = json!(1);
            row["target"] = target;
            json!({"type":"outgoing_call","row":row})
        };
        let mut hinted = call("c.py", "s2", "python", Value::Null);
        hinted["row"].as_object_mut().unwrap().remove("target");
        hinted["row"]["nativeCandidates"] = json!({"items":[key("d.rs", "s1", "rust"), key("e.py", "s2", "python")],
                "omitted":0,"complete":false});
        let target = json!({"rule":"layers","target":{"path":"a.rs","sid":"sid:v1:0",
            "sourceSetId":"s1","language":"rust"}});
        let rows = vec![
            call("a.rs", "s1", "rust", {
                let mut target = key("b.js", "s2", "javascript");
                target["kind"] = json!("internal");
                target
            }),
            call(
                "b.rs",
                "s1",
                "rust",
                json!({"kind":"external","symbol":{"symbol":"x"}}),
            ),
            hinted,
            json!({"type":"reference_production","row":{"view":"out","value":{
                "source":key("a.rs", "s1", "rust"),
                "target":{"kind":"externalPackage","package":"serde","standardLibrary":false,
                    "sourceSetId":"s1","language":"rust"},
                "sites":[{"line":2,"target":key("f.js", "s2", "javascript")},
                    {"line":3,"target":{"syntaxId":"sid:v1:1","line":4}}]}}}),
            json!({"type":"rule_instance","row":{
                "target":target["target"],"nextCall":{"tool":"trellis_rules_explain",
                "arguments":target}}}),
        ];
        let mut page = rows.clone();
        let mut defaults = Map::new();
        super::identity_defaults(&mut page, &mut defaults);
        assert_eq!(defaults["sourceSetId"], "s1");
        assert_eq!(defaults["language"], "rust");
        // Only defaulted values left the keys; the checker row is unchanged.
        assert_ne!(page, rows);
        assert_eq!(page[4], rows[4]);
        assert!(page[0]["row"].get("sourceSetId").is_none());
        assert_eq!(page[0]["row"]["target"]["sourceSetId"], "s2");
        assert_eq!(
            page[3]["row"]["value"]["sites"][1],
            rows[3]["row"]["value"]["sites"][1]
        );
        // Restoring the defaults at each key (an object with a path or package at the
        // listed places) gives back every original value.
        for row in &mut page {
            for pointer in super::identity_keys(row) {
                let key = row.pointer_mut(&pointer).unwrap().as_object_mut().unwrap();
                for field in ["sourceSetId", "language"] {
                    if !key.contains_key(field) {
                        key.insert(field.to_owned(), defaults[field].clone());
                    }
                }
            }
        }
        assert_eq!(page, rows);
    }
}
