//! Presentation-only projection of rules evidence; evaluation and stored proofs are untouched.
use serde_json::Value;

const FIELDS: &[&str] = &[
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

/// Derive the compact evidence schema from the full contract, keeping field semantics.
pub(crate) fn compact_schema(full: &Value, caller: &Value) -> Value {
    let mut schema = full.clone();
    schema["properties"]
        .as_object_mut()
        .expect("evidence properties")
        .retain(|key, _| FIELDS.contains(&key.as_str()));
    schema["required"]
        .as_array_mut()
        .expect("required evidence fields")
        .retain(|key| FIELDS.contains(&key.as_str().unwrap()));
    let mut caller = caller.clone();
    remove_syntax_id(&mut caller);
    if schema["properties"].get("caller").is_some() {
        schema["properties"]["caller"]["anyOf"][0] = caller;
    }
    for key in ["owner", "target"] {
        if schema["properties"].get(key).is_some() {
            remove_syntax_id(&mut schema["properties"][key]["anyOf"][0]);
        }
    }
    schema
}

fn remove_syntax_id(schema: &mut Value) {
    if let Some(fields) = schema["properties"].as_object_mut() {
        fields.remove("syntaxId");
    }
    if let Some(required) = schema["required"].as_array_mut() {
        required.retain(|key| key != "syntaxId");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn compact_rules_catalog_schemas_validate_full_and_projected_entries() {
        use std::io::Write;
        use std::process::{Command, Stdio};

        let document = json!({"sourceSetId":"s","language":"rust","path":"src/a.rs"});
        let evidence = json!({
            "document":document,"revisionId":"r","range":{"start":0,"end":10},
            "kind":"semanticBinding","syntaxId":null,"callId":null,"provenanceId":"proof",
            "caller":{"name":"run","document":document,"stableLookupKey":"src/a.rs::run",
                "syntaxId":"sid:v1:00000000000000000000000000000001"},
            "owner":{"name":null,"stableLookupKey":null,"syntaxId":"sid:v1:00000000000000000000000000000001"},
            "target":{"displayKey":"b","document":document,"lines":{"start":1,"end":2},
                "syntaxId":"sid:v1:00000000000000000000000000000001"}
        });
        let manifest = json!({
            "kind":"manifest","sourceSetId":"s","nativeRevisionId":"r",
            "dependencyHash":"a".repeat(64),"path":"Cargo.toml","contentHash":"b".repeat(64),
            "importRoot":"foo","section":"dependencies","key":"foo","versionConstraint":null
        });
        let full = json!({"evidence":[evidence, manifest]});
        let mut compact = full.clone();
        compact_evidence(&mut compact);
        let script = r#"
const {createRequire} = require('node:module');
const local = createRequire(process.cwd() + '/tests/mcp/package.json');
const Ajv = local('ajv/dist/2020.js').default;
const [entries, full, compact] = JSON.parse(require('node:fs').readFileSync(0, 'utf8'));
for (const entry of entries.filter(e => ['trellis_rules_check','trellis_rules_explain'].includes(e.name))) {
  for (const [index, name] of ['RuleEvidence', 'ManifestEvidence'].entries()) {
    const validate = new Ajv({strict:false}).compile({
      $defs:entry.outputSchema.$defs, $ref:'#/$defs/' + name
    });
    for (const payload of [full, compact]) {
      if (!validate(payload.evidence[index])) throw Error(JSON.stringify(validate.errors));
    }
  }
}
"#;
        let mut child = Command::new("node")
            .args(["-e", script])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("Node is required by tools/verify");
        child
            .stdin
            .take()
            .unwrap()
            .write_all(
                &serde_json::to_vec(&json!([crate::mcp::architecture::entries(), full, compact]))
                    .unwrap(),
            )
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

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
