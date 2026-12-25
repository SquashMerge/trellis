#![cfg(feature = "test-support")]
//! Explore's ranked metrics equal the stored ranking that `trellis metrics --rank-by` prints.
use crate::mcp_protocol::validate_structured_content;
use serde_json::{Value, json};

pub(super) async fn explore_checkout() -> crate::explore_catalog::Checkout {
    crate::explore_catalog::Checkout::with_files(&[
        ("one/package.json", r#"{"name":"shared"}"#),
        ("two/package.json", r#"{"name":"shared"}"#),
        ("one/a.js", "function nested(x) { if (x) { if (x > 1) { if (x > 2) return 3; } } return 0; }\n"),
        ("one/b.js", "function branches(x) { if (x) x++; if (x) x++; if (x) x++; if (x) x++; if (x) x++; return x; }\n"),
        ("one/nested/long.js", "function long() {\n let x = 0;\n x++;\n x++;\n x++;\n x++;\n x++;\n x++;\n return x;\n}\n"),
        ("two/params.js", "function many(a, b, c, d, e) { return a; }\n"),
        ("two/anon.js", "const callback = x => { if (x) return x; return 0; };\n"),
        ("two/ties.js", "function alpha() {}\nfunction beta() {}\nfunction zero() {}\n"),
        ("one/bad.js", "function recovered(x) { if (x) return 1; return 0; }\nconst broken = ;\n"),
        ("two/bad-empty.js", "const broken = ;\n"),
        (".trellis/rules.toml", "version = 1\n[layers.local]\nshared = true\npaths = ['one/**']\n[layers.other]\nshared = true\npaths = ['two/**']\n"),
    ]).await
}

fn legacy_rows(rows: &[Value]) -> Vec<Value> {
    rows.iter()
        .map(|row| {
            let mut row = row.clone();
            for score in ["cognitive", "cyclomatic", "loc", "parameters"] {
                row.as_object_mut().unwrap().remove(score);
            }
            row
        })
        .collect()
}

fn scan_metrics(
    session: &mut crate::explore_catalog::Session,
    mut args: Value,
) -> (Vec<Value>, Value) {
    let mut result = Vec::new();
    let mut metadata = None;
    let mut offset = 0;
    loop {
        args["offset"] = json!(offset);
        let answer = session.explore(args.clone());
        crate::explore_catalog::success(&answer);
        assert_eq!(answer["basis"], args["expectedBasis"]);
        assert_eq!(answer["partial"], true);
        let section = crate::explore_catalog::section(&answer, "metrics");
        assert!(crate::explore_catalog::codes(&answer).contains(&"syntaxOnly"));
        assert!(section["meta"]["metrics"].get("completeness").is_none());
        if let Some(metadata) = &metadata {
            assert_eq!(metadata, &section["meta"]["metrics"]);
        } else {
            metadata = Some(section["meta"]["metrics"].clone());
        }
        result.extend(crate::explore_catalog::rows(section, "metric"));
        match section["page"]["nextOffset"].as_u64() {
            Some(next) => {
                assert!(next > offset);
                offset = next;
            }
            None => {
                assert_eq!(section["page"]["total"], result.len());
                break;
            }
        }
    }
    (result, metadata.unwrap())
}

/// The whole checkout's ranking by `metric`, with the partial files.
fn ranking(
    session: &mut crate::explore_catalog::Session,
    metric: &str,
    basis: &Value,
) -> (Vec<Value>, Vec<Value>) {
    let (rows, meta) = scan_metrics(
        session,
        json!({"schemaVersion":1,"target":".","kind":"workspace","aspects":["metrics"],
            "metric":metric,"detail":"full","expectedBasis":basis,"limit":50}),
    );
    let partial = meta["partialFiles"].as_array().unwrap().clone();
    (legacy_rows(&rows), partial)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_metrics_1775_rankings_and_scopes() {
    let checkout = explore_checkout().await;
    let mut explore = checkout.session();
    let answer = explore.explore(json!({"schemaVersion":1,"target":".","kind":"workspace",
        "aspects":["metrics"]}));
    crate::explore_catalog::success(&answer);
    assert_eq!(
        crate::explore_catalog::section(&answer, "metrics")["meta"]["metrics"]["metric"],
        "cognitive"
    );
    let basis = answer["basis"].clone();
    for (metric, winner) in [
        ("cognitive", "nested"),
        ("cyclomatic", "branches"),
        ("loc", "long"),
        ("parameters", "many"),
    ] {
        let (all, partial_files) = ranking(&mut explore, metric, &basis);
        assert!(
            all.windows(2)
                .all(|pair| pair[0]["value"].as_f64() >= pair[1]["value"].as_f64()),
            "{metric}: the largest first"
        );
        assert_eq!(all[0]["name"], winner);
        let ties: Vec<_> = all
            .iter()
            .filter_map(|row| {
                row["name"]
                    .as_str()
                    .filter(|name| matches!(*name, "alpha" | "beta"))
            })
            .collect();
        assert_eq!(ties, ["alpha", "beta"]);
        assert!(
            all.iter()
                .any(|row| row["name"] == "zero" && (metric != "parameters" || row["value"] == 0))
        );
        for (target, kind) in [
            (".", "workspace"),
            ("one", "directory"),
            ("one/package.json", "app"),
        ] {
            let in_member = |path: &str| kind == "workspace" || path.starts_with("one/");
            for paths in [
                json!([]),
                json!(["one/nested/**", "two/**"]),
                json!(["absent/**"]),
            ] {
                let in_scope = |path: &str| {
                    paths.as_array().unwrap().is_empty()
                        || (paths[0] == "one/nested/**"
                            && (path.starts_with("one/nested/") || path.starts_with("two/")))
                };
                let expected: Vec<_> = all
                    .iter()
                    .filter(|row| {
                        let path = row["path"].as_str().unwrap();
                        in_member(path) && in_scope(path)
                    })
                    .cloned()
                    .collect();
                let (actual, meta) = scan_metrics(
                    &mut explore,
                    json!({"schemaVersion":1,
                    "target":target,"kind":kind,"aspects":["metrics"],"metric":metric,
                    "paths":paths,"detail":"full","expectedBasis":basis,"limit":2}),
                );
                assert_eq!(legacy_rows(&actual), expected, "{metric} {kind} {paths}");
                let partial: Vec<_> = partial_files
                    .iter()
                    .filter(|row| {
                        let path = row["path"].as_str().unwrap();
                        in_member(path) && in_scope(path)
                    })
                    .cloned()
                    .collect();
                assert_eq!(
                    meta,
                    json!({"metricsVersion":"metrics:v1","metric":metric,
                    "eligibleCount":expected.len(),"partialFileCount":partial.len(),"partialFiles":partial})
                );
            }
        }
    }
    let ambiguous = explore.explore(json!({"schemaVersion":1,"target":"shared","kind":"app",
        "aspects":["metrics"]}));
    crate::explore_catalog::success(&ambiguous);
    assert_eq!(ambiguous["data"]["candidates"].as_array().unwrap().len(), 2);
    assert_eq!(ambiguous["data"]["sections"], json!([]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_metrics_1775_file_and_layer_populations() {
    let checkout = explore_checkout().await;
    let mut explore = checkout.session();
    let pin = explore.explore(json!({"schemaVersion":1,"target":".","kind":"workspace"}))["basis"]
        .clone();
    for metric in ["cognitive", "cyclomatic", "loc", "parameters"] {
        let (all, _) = ranking(&mut explore, metric, &pin);
        for (target, kind) in [("one/a.js", "file"), ("local", "layer")] {
            for paths in [json!([]), json!(["one/a.js"]), json!(["two/**"])] {
                let expected: Vec<_> = all
                    .iter()
                    .filter(|row| {
                        let path = row["path"].as_str().unwrap();
                        (if kind == "file" {
                            path == target
                        } else {
                            path.starts_with("one/")
                        }) && (paths.as_array().unwrap().is_empty()
                            || (paths[0] == "one/a.js" && path == "one/a.js"))
                    })
                    .cloned()
                    .collect();
                let (actual, meta) = scan_metrics(
                    &mut explore,
                    json!({"schemaVersion":1,
                    "target":target,"kind":kind,"aspects":["metrics"],"metric":metric,
                    "detail":"full","expectedBasis":pin,"paths":paths,"limit":1}),
                );
                assert_eq!(legacy_rows(&actual), expected, "{metric} {kind} {paths}");
                assert_eq!(meta["eligibleCount"], expected.len());
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_metrics_1775_details_counts_and_partial_files() {
    use trellis::mcp::catalog::{OutputSchemas, advertised};
    let checkout = explore_checkout().await;
    let mut explore = checkout.session();
    let basis =
        explore.explore(json!({"schemaVersion":1,"target":".","kind":"workspace"}))["basis"]
            .clone();
    let mut rankings = std::collections::BTreeMap::new();
    for metric in ["cognitive", "cyclomatic", "loc", "parameters"] {
        rankings.insert(metric, ranking(&mut explore, metric, &basis));
    }
    assert!(
        rankings["cognitive"]
            .0
            .iter()
            .any(|row| row["kind"] == "anonymousFunction" && row["name"].is_null())
    );
    let partial = &json!(rankings["cognitive"].1);
    assert_eq!(partial.as_array().unwrap().len(), 2, "{partial}");
    let full_schema = &advertised(OutputSchemas::Full)[0]["outputSchema"];
    let advertised_schema = &advertised(OutputSchemas::Envelope)[0]["outputSchema"];
    let mut envelopes = Vec::new();
    for metric in ["cognitive", "cyclomatic", "loc", "parameters"] {
        let args = json!({"schemaVersion":1,"target":".","kind":"workspace","aspects":["metrics"],
            "metric":metric,"expectedBasis":basis,"limit":50});
        let compact = explore.explore(args.clone());
        let mut args = args;
        args["detail"] = json!("full");
        let full = explore.explore(args);
        let full_section = crate::explore_catalog::section(&full, "metrics");
        let compact_section = crate::explore_catalog::section(&compact, "metrics");
        let full_rows = crate::explore_catalog::rows(full_section, "metric");
        let compact_rows: Vec<_> = crate::explore_catalog::expanded_rows(compact_section)
            .into_iter()
            .map(|mut row| {
                // An unnamed callable's row leaves its null name out (#1852).
                let name = row["row"]["name"].take();
                row["row"]["name"] = name;
                row["row"].take()
            })
            .collect();
        assert_eq!(compact_rows.len(), full_rows.len());
        assert_eq!(full_section["meta"]["metrics"]["partialFiles"], *partial);
        assert_eq!(full_section["meta"]["metrics"]["partialFileCount"], 2);
        assert!(
            compact_section["meta"]["metrics"]
                .get("partialFiles")
                .is_none()
        );
        for (full, compact) in full_rows.iter().zip(&compact_rows) {
            assert_eq!(
                compact
                    .as_object()
                    .unwrap()
                    .keys()
                    .map(String::as_str)
                    .collect::<Vec<_>>(),
                [
                    "cognitive",
                    "cyclomatic",
                    "kind",
                    "lines",
                    "loc",
                    "lookupKey",
                    "name",
                    "parameters",
                    "path",
                    "role"
                ]
            );
            for field in ["name", "kind", "role", "path"] {
                assert_eq!(compact[field], full[field]);
            }
            for score in ["cognitive", "cyclomatic", "loc", "parameters"] {
                let expected = rankings[score]
                    .0
                    .iter()
                    .find(|row| row["sid"] == full["sid"])
                    .unwrap()["value"]
                    .clone();
                assert_eq!(compact[score], expected);
                if score == metric {
                    assert_eq!(full["value"], expected);
                    assert!(full.get(score).is_none());
                } else {
                    assert_eq!(full[score], expected);
                }
            }
            assert!(compact["lines"]["start"].as_u64().unwrap() >= 1);
            let resolved = explore.explore(json!({"schemaVersion":1,"target":compact["lookupKey"],
                "kind":"symbol","aspects":["metrics"],"expectedBasis":basis,"detail":"full"}));
            assert_eq!(
                resolved["data"]["resolved"]["identity"]["syntaxId"],
                full["sid"]
            );
        }
        for answer in [compact, full] {
            envelopes.push(json!({"name":"trellis_explore","structuredContent":answer,
                "fullSchema":full_schema,"advertisedSchema":advertised_schema}));
        }
    }
    for detail in ["compact", "full"] {
        let answer = explore.explore(json!({"schemaVersion":1,"target":".","kind":"workspace",
            "aspects":["metrics"],"paths":["two/bad-empty.js"],"detail":detail,"expectedBasis":basis}));
        crate::explore_catalog::success(&answer);
        let section = crate::explore_catalog::section(&answer, "metrics");
        assert_eq!(section["rows"], json!([]));
        assert_eq!(section["meta"]["metrics"]["eligibleCount"], 0);
        assert_eq!(section["meta"]["metrics"]["partialFileCount"], 1);
        assert_eq!(answer["partial"], true);
        if detail == "full" {
            assert_eq!(
                section["meta"]["metrics"]["partialFiles"][0]["path"],
                "two/bad-empty.js"
            );
        }
    }
    validate_structured_content(&envelopes);
}
