//! Compact wire rows over the same retained facts and labels as full Explore.
//! Keep navigation inline so clients need no proof tables to locate a row.
use anyhow::{Context, Result};
use serde_json::{Value, json};

fn keep(value: &mut Value, fields: &[&str]) {
    if let Some(object) = value.as_object_mut() {
        object.retain(|key, _| fields.contains(&key.as_str()));
    }
}

fn items(value: &mut Value) -> impl Iterator<Item = &mut Value> {
    value.as_array_mut().into_iter().flatten()
}

fn document(value: &mut Value, documents: &Value) -> Result<()> {
    let reference = value["doc"]
        .as_u64()
        .context("store_unavailable: Explore document ref")?;
    let key = documents
        .get(reference as usize)
        .and_then(|entry| entry.get("document"))
        .context("store_unavailable: Explore document key")?;
    value["document"] = key.clone();
    Ok(())
}

fn call(row: &mut Value, documents: &Value) -> Result<()> {
    document(row, documents)?;
    // Name hints are navigation, not proof. Keep their exact IDs and inline locations.
    if let Some(hints) = row.get_mut("nativeCandidates") {
        for hint in items(&mut hints["items"]) {
            document(hint, documents)?;
            keep(hint, &["syntaxId", "name", "document", "range"]);
        }
    }
    let target = &row["binding"]["declaredTarget"];
    // `targetId` is set only for an exact, non-stale internal target. An external binding
    // can still be pending or stale; make it navigable only at the external boundary.
    let navigable = match target["kind"].as_str() {
        Some("internal") => row["targetId"].is_string(),
        Some("external") => row["boundaryReason"] == "external",
        _ => false,
    };
    if navigable {
        let mut target = target.clone();
        keep(&mut target, &["kind", "symbol", "syntaxId", "document"]);
        row["target"] = target;
    }
    keep(
        row,
        &[
            "callId",
            "ownerSyntaxId",
            "callerDisplayKey",
            "callerRole",
            "document",
            "lines",
            "range",
            "calleeText",
            "calleeTextTruncated",
            "matchedBy",
            "target",
            "targetId",
            "disposition",
            "boundaryReason",
            "bindingMatch",
            "freshness",
            "evidenceTier",
            "nativeCandidates",
        ],
    );
    Ok(())
}

/// A structural row describes captured syntax. A projected semantic edge or verdict can refer
/// to an older basis even if none of its retained site samples do.
fn freshness(value: &Value, samples: &[&str]) -> Value {
    if let Some(label) = value.get("freshness") {
        return label.clone();
    }
    let labels = samples.iter().flat_map(|field| {
        value[*field]
            .as_array()
            .into_iter()
            .flatten()
            .map(|site| &site["freshness"])
    });
    let mut possibly_stale = value.get("projection").is_some_and(|p| !p.is_null());
    for label in labels {
        match label.as_str() {
            Some("stale") => return json!("stale"),
            Some("possiblyStale") => possibly_stale = true,
            _ => {}
        }
    }
    json!(if possibly_stale { "possiblyStale" } else { "fresh" })
}

fn reference_site(site: &mut Value) {
    site["freshness"] = freshness(site, &[]);
    keep(
        site,
        &[
            "ownerSyntaxId",
            "role",
            "range",
            "lines",
            "relationKind",
            "spelling",
            "callId",
            "caller",
            "callerReason",
            "owner",
            "target",
            "targetReason",
            "mapping",
            "freshness",
            "semanticBoundary",
        ],
    );
    // Both records locate the owner; prefer the more complete caller when present.
    if !site["caller"].is_null() {
        site.as_object_mut().expect("reference site").remove("owner");
    }
}

fn edge(edge: &mut Value) {
    edge["freshness"] = freshness(edge, &["sites"]);
    for site in items(&mut edge["sites"]) {
        reference_site(site);
    }
    keep(
        edge,
        &[
            "source",
            "target",
            "count",
            "kindCounts",
            "sites",
            "omittedSites",
            "evidenceTier",
            "semanticSites",
            "freshness",
        ],
    );
}

fn rule_evidence(value: &mut Value) {
    for site in items(&mut value["evidence"]) {
        site["freshness"] = freshness(site, &[]);
        keep(
            site,
            &[
                "kind",
                "document",
                "path",
                "syntaxId",
                "callId",
                "range",
                "lines",
                "relationKind",
                "spelling",
                "caller",
                "callerReason",
                "owner",
                "target",
                "targetReason",
                "semanticBoundary",
                "request",
                "freshness",
                "importRoot",
                "section",
                "key",
                "versionConstraint",
                "catalog",
                "entry",
            ],
        );
    }
}

fn rule(row: &mut Value) {
    for constraint in items(&mut row["constraints"]) {
        constraint["freshness"] = freshness(constraint, &["evidence"]);
        rule_evidence(constraint);
        keep(
            constraint,
            &[
                "mode",
                "kind",
                "targetRole",
                "status",
                "evidence",
                "unresolved",
                "freshness",
            ],
        );
    }
    row["freshness"] = freshness(row, &["evidence", "constraints"]);
    rule_evidence(row);
    keep(
        row,
        &[
            "rule",
            "target",
            "destination",
            "sourceLayer",
            "destinationLayer",
            "status",
            "excepted",
            "exceptionReason",
            "constraints",
            "evidence",
            "unresolved",
            "referenceCount",
            "kindCounts",
            "omittedEvidence",
            "freshness",
        ],
    );
}

fn package(value: &mut Value) {
    // Manifest locations and catalog entries explain which package was selected.
    for origin in items(&mut value["evidence"]) {
        keep(
            origin,
            &[
                "kind",
                "path",
                "importRoot",
                "section",
                "key",
                "versionConstraint",
                "catalog",
                "entry",
            ],
        );
    }
    keep(value, &["identity", "ecosystem", "evidence"]);
}

fn app_ref(value: &mut Value) {
    if let Some(app) = value.get_mut("app") {
        keep(app, &["name", "kind", "manifest", "roots", "entries"]);
    }
}

fn compact_row(tagged: &mut Value, documents: &Value) -> Result<()> {
    let tag = tagged["type"]
        .as_str()
        .context("store_unavailable: Explore row tag")?
        .to_owned();
    let row = &mut tagged["row"];
    match tag.as_str() {
        "membership" => app_ref(&mut row["app"]),
        "declaration" => {
            let value = &mut row["value"];
            value["freshness"] = value["evidence"]["freshness"].take();
            keep(
                value,
                &[
                    "stableLookupKey",
                    "displayKey",
                    "lines",
                    "declaration",
                    "freshness",
                ],
            );
            keep(
                &mut value["declaration"],
                &["syntaxId", "name", "kind", "role", "lookupKey", "range"],
            );
        }
        "incoming_call" | "outgoing_call" => call(row, documents)?,
        "source_line" => {
            row["freshness"] = row["evidence"]["freshness"].take();
            keep(row, &["path", "startLine", "endLine", "text", "freshness"]);
        }
        "reference_module" => keep(&mut row["value"], &["identity"]),
        "reference_external_package" => package(&mut row["value"]),
        "reference_production" | "reference_test" => edge(&mut row["value"]),
        "reference_unresolved" => {
            reference_site(&mut row["value"]["site"]);
            row["value"]["disposition"] = json!("unresolved");
            row["value"]["freshness"] = row["value"]["site"]["freshness"].clone();
        }
        "observed_user" => {
            if row["target"]["kind"] == "app" {
                app_ref(&mut row["target"]["app"]);
            }
            edge(&mut row["value"]);
        }
        "governance" => keep(row, &["paths"]),
        "rule_instance" | "rule_test_only" => rule(row),
        "rule_external_package" => package(row),
        // These DTOs are already navigation, structural locations or configuration identity.
        "configured_dependency" | "handler" | "endpoint_site" | "endpoint" | "rule_unassigned" => {}
        _ => anyhow::bail!("store_unavailable: unknown Explore row tag"),
    }
    Ok(())
}

pub(super) fn section(rows: &mut [Value], meta: &mut Value) -> Result<()> {
    // These are the same checkout-wide facts on every governance row.
    if let Some(row) = rows.iter().find(|row| row["type"] == "governance") {
        let governance = &row["row"];
        meta["rules"]["governance"] = json!({
            "layerPolicy":governance["layerPolicy"],"denied":governance["denied"],
            "limitations":governance["limitations"]
        });
    }
    for row in rows {
        compact_row(row, &meta["native"]["documents"])?;
    }
    let native = &mut meta["native"];
    keep(native, &["kind", "root", "incoming", "outgoing"]);
    if let Some(incoming) = native.get_mut("incoming") {
        keep(
            incoming,
            &["match", "boundElsewhereOmitted", "pointsElsewhereOmitted"],
        );
    }
    if let Some(references) = meta.get_mut("references") {
        for direction in ["out", "in", "users"] {
            if let Some(header) = references.get_mut(direction) {
                keep(
                    header,
                    &[
                        "evidenceTier",
                        "semanticComplete",
                        "semanticDocumentStatus",
                        "partial",
                        "counts",
                        "limitations",
                    ],
                );
            }
        }
    }
    if let Some(rules) = meta.get_mut("rules") {
        keep(rules, &["rulesFile", "check", "governance"]);
        if let Some(check) = rules.get_mut("check") {
            keep(
                check,
                &[
                    "counts",
                    "apps",
                    "noApp",
                    "testCounts",
                    "unassignedFileCount",
                    "limitations",
                    "semanticDocumentStatus",
                    "partial",
                ],
            );
        }
    }
    if let Some(query) = meta["endpoints"].get_mut("query") {
        keep(query, &["evidence", "extracted", "limitations"]);
    }
    for warning in items(&mut meta["labels"]["warnings"]) {
        keep(warning, &["code", "message"]);
    }
    Ok(())
}
