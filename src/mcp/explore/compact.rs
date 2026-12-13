//! Compact wire rows over the validated, page-local projection. Keep navigation and
//! status inline when dropping the evidence tables that full rows refer to.
use crate::semantic_records::Freshness;
use anyhow::{Context, Result};
use serde_json::{Value, json};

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

pub(super) fn page(rows: &mut [Value], meta: &mut Value) -> Result<()> {
    let documents = meta["native"]
        .as_object_mut()
        .and_then(|native| native.remove("documents"))
        .unwrap_or(Value::Null);
    for row in rows {
        project_row(row, &documents, &mut meta["rules"])?;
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

fn project_row(tagged: &mut Value, documents: &Value, rules: &mut Value) -> Result<()> {
    let tag = tagged["type"].as_str().unwrap_or_default().to_owned();
    let row = &mut tagged["row"];
    match tag.as_str() {
        "declaration" => {
            let value = &mut row["value"];
            retain_evidence_status(value);
            omit(value, &["doc"]);
            omit(
                &mut value["declaration"],
                &["ancestors", "header", "key", "nameRange"],
            );
        }
        "incoming_call" | "outgoing_call" => call(row, documents)?,
        "membership" => {
            compact_app(&mut row["app"]);
            mark_fresh(row);
        }
        "reference_module" => {
            omit(&mut row["value"], PROOF_FIELDS);
            mark_fresh(&mut row["value"]);
        }
        "reference_external_package" => package(&mut row["value"]),
        "rule_external_package" => package(row),
        "reference_production" | "reference_test" | "observed_user" => {
            if let Some(app) = row
                .get_mut("target")
                .and_then(|target| target.get_mut("app"))
            {
                compact_app(app);
            }
            let edge = &mut row["value"];
            let mut freshness = aggregate_freshness(edge);
            for site in items(&mut edge["sites"]) {
                freshness = freshness.max(location(site));
            }
            omit(edge, &["projection"]);
            edge["freshness"] = json!(freshness);
        }
        "reference_unresolved" => {
            let value = &mut row["value"];
            let freshness = location(&mut value["site"]);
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

fn call(row: &mut Value, documents: &Value) -> Result<()> {
    inline_document(row, documents)?;
    let target = &row["binding"]["declaredTarget"];
    // Only expose an internal document for a target the reader could locate.
    // The call's disposition, boundary and freshness still qualify that target.
    let target = match target["kind"].as_str() {
        Some("internal") if row["targetId"].is_string() => Some(
            json!({"kind":"internal","syntaxId":row["targetId"],"document":target["document"]}),
        ),
        Some("external") if row["disposition"] == "external" => Some(target.clone()),
        _ => None,
    };
    omit(row, PROOF_FIELDS);
    omit(row, &["displayKey"]);
    if let Some(target) = target {
        row["target"] = target;
    }
    if let Some(hints) = row.get_mut("nativeCandidates") {
        for hint in items(&mut hints["items"]) {
            inline_document(hint, documents)?;
        }
    }
    Ok(())
}

fn inline_document(row: &mut Value, documents: &Value) -> Result<()> {
    let doc = row["doc"]
        .as_u64()
        .and_then(|index| usize::try_from(index).ok())
        .and_then(|index| documents.get(index))
        .and_then(|entry| entry.get("document"))
        .context("store_unavailable: Explore document reference absent")?;
    omit(row, &["doc"]);
    row["document"] = doc.clone();
    Ok(())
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

fn compact_app(reference: &mut Value) {
    if let Some(app) = reference.get_mut("app") {
        omit(app, &["fileCount", "languages", "source"]);
    }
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
