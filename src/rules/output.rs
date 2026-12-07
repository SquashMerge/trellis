//! Presentation-only projection of rules evidence; evaluation and stored proofs are untouched.
use serde_json::Value;

pub(crate) const FIELDS: &[&str] = &[
    "document",
    "range",
    "kind",
    "caller",
    "callerReason",
    "lines",
    "relationKind",
    "spelling",
    "owner",
    "target",
    "targetReason",
    "request",
    "freshness",
    "historicalFreshness",
    "semanticBoundary",
    "sourceSetId",
    "language",
    "path",
    "importRoot",
    "section",
    "key",
    "versionConstraint",
    "catalog",
    "entry",
];

/// Drop proof material from every evidence array, including constraint evidence.
/// Missing optional fields stay missing; explicit nulls stay null. Document identity and
/// byte ranges remain useful even for declaration evidence without source line spans.
pub fn compact_evidence(value: &mut Value) {
    match value {
        Value::Object(object) => {
            for (key, child) in object {
                if key == "evidence" {
                    for entry in child.as_array_mut().into_iter().flatten() {
                        if let Some(fields) = entry.as_object_mut() {
                            fields.retain(|key, _| FIELDS.contains(&key.as_str()));
                            for key in ["caller", "owner", "target"] {
                                if let Some(navigation) =
                                    fields.get_mut(key).and_then(Value::as_object_mut)
                                {
                                    navigation.remove("syntaxId");
                                }
                            }
                            let document = fields.get("document").cloned();
                            if let Some(caller) =
                                fields.get_mut("caller").and_then(Value::as_object_mut)
                            {
                                if caller.get("document") == document.as_ref() {
                                    caller.remove("document");
                                }
                            }
                            if fields.get("caller").is_some_and(|caller| !caller.is_null()) {
                                fields.remove("owner");
                            }
                        }
                    }
                } else {
                    compact_evidence(child);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(compact_evidence),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn compact_rules_evidence_retains_source_and_navigation_everywhere() {
        let full = json!({
            "document":{"sourceSetId":"s","language":"rust","path":"src/a.rs"},
            "range":{"start":4,"end":20}, "kind":"semanticBinding",
            "caller":{"name":"run","stableLookupKey":"src/a.rs::run","syntaxId":"sid"},
            "lines":{"start":2,"end":4},"relationKind":"call","spelling":"b()",
            "target":{"displayKey":"b","document":{"path":"src/b.rs"},
                "lines":{"start":8,"end":9},"syntaxId":"target-sid"},
            "revisionId":"revision","provenanceId":"proof","basis":{"hash":"h"},
            "derivedFrom":{"factDigest":"digest"},"basisRef":0,
            "projection":{"basisNativeRevisionId":"revision"}
        });
        let mut expected = full.clone();
        for field in [
            "revisionId",
            "provenanceId",
            "basis",
            "derivedFrom",
            "basisRef",
            "projection",
        ] {
            expected.as_object_mut().unwrap().remove(field);
        }
        expected["caller"]
            .as_object_mut()
            .unwrap()
            .remove("syntaxId");
        expected["target"]
            .as_object_mut()
            .unwrap()
            .remove("syntaxId");
        let mut result = json!({
            "counts":{"deviates":1}, "instances":[{"status":"deviates",
                "evidence":[full.clone(), {"kind":"declaration","document":{"path":"a.rs"},"range":{"start":0,"end":2},"revisionId":"r"}],
                "constraints":[{"evidence":[full.clone()]}]}],
            "testOnly":[{"evidence":[full, {"caller":null,"lines":null,"target":null}]}],
            "externalPackages":[{"evidence":[{"kind":"manifest","path":"Cargo.toml",
                "section":"dependencies","key":"foo","contentHash":"proof","nativeRevisionId":"r"}]}]
        });
        compact_evidence(&mut result);
        assert_eq!(result["instances"][0]["evidence"][0], expected);
        assert_eq!(
            result["instances"][0]["constraints"][0]["evidence"][0],
            expected
        );
        assert_eq!(result["testOnly"][0]["evidence"][0], expected);
        assert_eq!(
            result["testOnly"][0]["evidence"][1],
            json!({"caller":null,"lines":null,"target":null})
        );
        assert_eq!(
            result["instances"][0]["evidence"][1],
            json!({"kind":"declaration","document":{"path":"a.rs"},"range":{"start":0,"end":2}})
        );
        assert_eq!(
            result["externalPackages"][0]["evidence"][0],
            json!({"kind":"manifest","path":"Cargo.toml","section":"dependencies","key":"foo"})
        );
        assert_eq!(result["counts"], json!({"deviates":1}));
    }
}
