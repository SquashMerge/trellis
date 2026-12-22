#![cfg(feature = "test-support")]
//! Full-detail sections carry the rows, evidence and labels the single-purpose tool
//! returns for that aspect on the same index (#1584).
use crate::explore_catalog::{Checkout, labels, rows, section, success};
use serde_json::{Value, json};
use trellis::mcp::catalog::ToolSet;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_workspace_1775_declaration_states() {
    let temp = tempfile::tempdir().unwrap();
    let (identity, topology) = crate::mcp_protocol::published_inactive_checkout(
        temp.path(),
        &crate::explore_catalog::files(),
    );
    let (checkout, _release) = Checkout::held(temp, identity, topology).await;
    let mut explore = checkout.session(ToolSet::Explore);
    let mut classic = checkout.session(ToolSet::Default);
    for expected in ["building", "ready", "invalidRules"] {
        if expected == "ready" {
            let runtime = checkout
                .registry
                .lock()
                .await
                .runtime(&checkout.identity.root_key)
                .unwrap();
            let scheduler = runtime.browser_scheduler().unwrap();
            scheduler.architecture_hint();
            tokio::task::spawn_blocking(move || scheduler.await_architecture_idle_for_tests())
                .await
                .unwrap();
        } else if expected == "invalidRules" {
            std::fs::write(
                checkout.identity.root.join(".trellis/rules.toml"),
                "version = [",
            )
            .unwrap();
        }
        let answer = explore.explore(json!({"schemaVersion":1,"target":".","kind":"workspace",
            "detail":"full","paths":["absent/**"]}));
        success(&answer);
        let direct = classic.ask("trellis_workspace_describe", json!({"schemaVersion":1}));
        assert!(direct.get("error").is_none(), "{direct}");
        assert_eq!(answer["basis"], direct["evidenceBasis"]);
        assert_eq!(answer["catchingUp"], true);
        let declaration = section(&answer, "declaration");
        assert_eq!(
            rows(declaration, "language"),
            *direct["data"]["languages"].as_array().unwrap()
        );
        assert_eq!(rows(declaration, "language").len(), 5);
        let status = &rows(declaration, "workspace_status")[0];
        for field in [
            "indexState",
            "progress",
            "watcherDegraded",
            "toolVersion",
            "searchIndex",
        ] {
            assert_eq!(status[field], direct["data"][field], "{field}");
        }
        assert_eq!(status["indexState"], "ready");
        assert_eq!(status["progress"], Value::Null);
        assert_eq!(
            declaration["meta"]["workspace"]["limits"],
            direct["data"]["limits"]
        );
        assert_eq!(declaration["meta"]["workspace"]["apps"]["state"], expected);
        assert_eq!(direct["data"]["apps"]["state"], expected);
        assert_eq!(answer["partial"], direct["partial"]);
        let apps = rows(declaration, "app");
        if expected == "ready" {
            assert_eq!(
                apps.iter()
                    .map(|row| row["app"].clone())
                    .collect::<Vec<_>>(),
                *direct["data"]["apps"]["items"].as_array().unwrap()
            );
            assert_eq!(
                rows(declaration, "no_app"),
                vec![direct["data"]["apps"]["noApp"].clone()]
            );
            let compact =
                explore.explore(json!({"schemaVersion":1,"target":".","kind":"workspace"}));
            for language in rows(section(&compact, "declaration"), "language") {
                assert_eq!(
                    language["semantic"]
                        .as_object()
                        .unwrap()
                        .keys()
                        .map(String::as_str)
                        .collect::<Vec<_>>(),
                    ["available", "documentStatus", "freshness"]
                );
                assert!(language["coverage"].is_object());
            }
        } else {
            assert!(apps.is_empty());
            assert!(rows(declaration, "no_app").is_empty());
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_workspace_1775_endpoints_scope_and_witnesses() {
    let mut files = crate::explore_catalog::files();
    files
        .iter_mut()
        .find(|(path, _)| *path == "src/main.rs")
        .unwrap()
        .1 = "async fn health() {}\nasync fn duplicate() {}\nfn router() -> Router { Router::new().route(\"/health\", get(health)).route(\"/duplicate\", get(duplicate)) }\nfn main() {}\n";
    // Rust deduplicates method/template registrations. A second supported
    // extractor supplies a duplicate without changing that existing policy.
    files.push(("web/server.js", "import express from 'express';\nconst app = express();\napp.get('/duplicate', (req, res) => res.send('ok'));\n"));
    let clients: Vec<_> = (0..8)
        .map(|index| {
            (
                format!("web/client{index}.js"),
                format!(
                    "export function call{index}() {{ fetch('/health'); fetch('/client-only'); }}\n"
                ),
            )
        })
        .collect();
    files.extend(
        clients
            .iter()
            .map(|(path, source)| (path.as_str(), source.as_str())),
    );
    let checkout = Checkout::with_files(&files).await;
    let mut explore = checkout.session(ToolSet::Explore);
    let direct = checkout
        .session(ToolSet::Default)
        .ask("trellis_endpoints", json!({"schemaVersion":1,"limit":50}));
    assert!(direct.get("error").is_none(), "{direct}");
    let expected = direct["data"]["endpoints"].as_array().unwrap();
    assert!(
        expected
            .iter()
            .filter(|row| row["pathTemplate"] == "/duplicate")
            .count()
            >= 2,
        "{expected:?}"
    );
    assert!(
        expected.iter().any(|row| row["list"] == "clientOnly"),
        "{expected:?}"
    );
    let whole = explore.explore(json!({"schemaVersion":1,"target":".","kind":"workspace",
        "aspects":["endpoints"],"detail":"full","limit":50}));
    success(&whole);
    assert_eq!(whole["basis"], direct["evidenceBasis"]);
    assert_eq!(rows(section(&whole, "endpoints"), "endpoint"), *expected);
    let scoped = explore.explore(json!({"schemaVersion":1,"target":".","kind":"workspace",
        "aspects":["endpoints"],"detail":"full","paths":["web/client7.js"],"limit":50}));
    success(&scoped);
    let selected = rows(section(&scoped, "endpoints"), "endpoint");
    assert!(!selected.is_empty());
    // The matching client is deliberately beyond each five-site sample. Filtering
    // the sample instead of the retained witness relation would lose these routes.
    let health = selected
        .iter()
        .find(|row| row["pathTemplate"] == "/health")
        .expect("unsampled witness retains health");
    assert!(health["callSiteCount"].as_u64().unwrap() > 5, "{health}");
    assert!(
        health["callSites"]
            .as_array()
            .unwrap()
            .iter()
            .all(|site| site["path"] != "web/client7.js")
    );
    for row in selected {
        assert!(expected.contains(&row), "{row}");
    }
    assert!(scoped["partial"].as_bool().unwrap());
    let empty = explore.explore(json!({"schemaVersion":1,"target":".","kind":"workspace",
        "aspects":["endpoints"],"paths":["absent/**"]}));
    success(&empty);
    assert!(rows(section(&empty, "endpoints"), "endpoint").is_empty());
    let checkout = Checkout::with_files(&[("only.js", "export function only() {}\n")]).await;
    let not_extracted = checkout
        .session(ToolSet::Explore)
        .explore(json!({"schemaVersion":1,
        "target":".","kind":"workspace","aspects":["endpoints"]}));
    success(&not_extracted);
    assert_eq!(
        section(&not_extracted, "endpoints")["meta"]["endpoints"]["query"]["extracted"],
        false
    );
    assert!(rows(section(&not_extracted, "endpoints"), "endpoint").is_empty());
}

/// One explore section and the single-purpose tool's answer, both on the same basis.
async fn pair(mut explore: Value, aspect: &str, tool: &str, arguments: Value) -> (Value, Value) {
    let checkout = Checkout::new().await;
    explore["detail"] = json!("full");
    let answer = checkout.session(ToolSet::Explore).explore(explore);
    success(&answer);
    let direct = checkout.session(ToolSet::All).ask(tool, arguments);
    assert!(direct.get("error").is_none(), "{direct}");
    assert_eq!(answer["basis"], direct["evidenceBasis"]);
    (section(&answer, aspect).clone(), direct)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_parity_declaration() {
    let (section, direct) = pair(
        json!({"schemaVersion":1,"target":"src/lib.rs::target","aspects":["declaration"]}),
        "declaration",
        "trellis_declaration",
        json!({"schemaVersion":1,"lookupKey":"src/lib.rs::target"}),
    )
    .await;
    let mut expected = direct["data"].clone();
    let native = &section["meta"]["native"];
    for field in ["documents", "coverage", "provenance"] {
        assert_eq!(native[field], expected[field], "{field}");
        expected.as_object_mut().unwrap().remove(field);
    }
    let declarations = rows(&section, "declaration");
    assert_eq!(declarations.len(), 1);
    assert_eq!(declarations[0]["value"], expected);
    assert_eq!(declarations[0]["document"]["path"], "src/lib.rs");
    assert_eq!(native["kind"], "declaration");
    assert_eq!(section["meta"]["labels"], labels(&direct));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_parity_callers() {
    let (section, direct) = pair(
        json!({"schemaVersion":1,"target":"src/lib.rs::target","aspects":["callers"],"limit":50}),
        "callers",
        "trellis_incoming_calls",
        json!({"schemaVersion":1,"lookupKey":"src/lib.rs::target","compact":false,"limit":50}),
    )
    .await;
    let data = &direct["data"];
    assert_eq!(
        rows(&section, "incoming_call"),
        *data["callers"].as_array().unwrap()
    );
    let native = &section["meta"]["native"];
    for field in [
        "documents",
        "coverage",
        "provenance",
        "semanticBases",
        "semanticDocuments",
    ] {
        assert_eq!(native[field], data[field], "{field}");
    }
    for field in ["match", "scopeCoverage", "bindingMatches"] {
        assert_eq!(native["incoming"][field], data[field], "{field}");
    }
    assert_eq!(native["root"]["displayKey"], data["displayKey"]);
    assert!(native["outgoing"].is_null());
    assert_eq!(section["meta"]["labels"], labels(&direct));
    // Production and test callers keep the roles the tool reports.
    let roles: Vec<_> = data["callers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|caller| caller["callerRole"].clone())
        .collect();
    assert!(roles.contains(&json!("test")) && roles.contains(&json!("production")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_parity_callees() {
    let (section, direct) = pair(
        json!({"schemaVersion":1,"target":"src/lib.rs::caller","aspects":["callees"],"limit":50}),
        "callees",
        "trellis_outgoing_calls",
        json!({"schemaVersion":1,"lookupKey":"src/lib.rs::caller","compact":false,"limit":50}),
    )
    .await;
    let data = &direct["data"];
    assert_eq!(
        rows(&section, "outgoing_call"),
        *data["calls"].as_array().unwrap()
    );
    assert_eq!(data["calls"].as_array().unwrap().len(), 2);
    let native = &section["meta"]["native"];
    for field in [
        "documents",
        "coverage",
        "provenance",
        "semanticBases",
        "semanticDocuments",
    ] {
        assert_eq!(native[field], data[field], "{field}");
    }
    assert_eq!(native["root"]["symbolId"], data["symbolId"]);
    assert_eq!(native["root"]["stableLookupKey"], data["stableLookupKey"]);
    assert!(native["incoming"].is_null());
    assert_eq!(section["meta"]["labels"], labels(&direct));
}

/// A file's outgoing references equal `trellis_references` for that path; its incoming
/// references equal the whole checkout's edges whose target is the file.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_parity_references() {
    let checkout = Checkout::new().await;
    let answer = checkout.session(ToolSet::Explore).explore(
        json!({"schemaVersion":1,"target":"src/lib.rs","aspects":["references"],"detail":"full"}),
    );
    success(&answer);
    let section = section(&answer, "references");
    let mut all = checkout.session(ToolSet::All);
    let mut out = all.ask(
        "trellis_references",
        json!({"schemaVersion":1,"paths":["src/lib.rs"]}),
    );
    let mut whole = all.ask("trellis_references", json!({"schemaVersion":1}));
    // #1790: a standalone page marks the first row of each array; an Explore row marks its
    // row object, not its `value`, so the values compare without the marker.
    let unmarked = |answer: &mut Value| {
        for rows in answer["data"].as_object_mut().unwrap().values_mut() {
            for row in rows.as_array_mut().into_iter().flatten() {
                if let Some(row) = row.as_object_mut() {
                    row.remove("list");
                }
            }
        }
    };
    unmarked(&mut out);
    unmarked(&mut whole);
    let view = |view: &str, tag: &str| -> Vec<Value> {
        rows(section, tag)
            .into_iter()
            .filter(|row| row["view"] == view)
            .map(|row| row["value"].clone())
            .collect()
    };
    for (tag, field) in [
        ("reference_module", "modules"),
        ("reference_external_package", "externalPackages"),
        ("reference_production", "production"),
        ("reference_test", "tests"),
        ("reference_unresolved", "unresolved"),
    ] {
        assert_eq!(
            view("out", tag),
            *out["data"][field].as_array().unwrap(),
            "{field}"
        );
    }
    for (tag, field) in [
        ("reference_production", "production"),
        ("reference_test", "tests"),
    ] {
        let expected: Vec<_> = whole["data"][field]
            .as_array()
            .unwrap()
            .iter()
            .filter(|edge| edge["target"]["path"] == "src/lib.rs")
            .cloned()
            .collect();
        assert_eq!(view("in", tag), expected, "{field}");
    }
    assert!(!view("in", "reference_production").is_empty());
    // The whole header is the standalone answer's public data without its paged rows.
    let mut expected = out["data"].clone();
    for field in [
        "modules",
        "externalPackages",
        "production",
        "tests",
        "unresolved",
        "groups",
        "page",
    ] {
        expected.as_object_mut().unwrap().remove(field);
    }
    assert_eq!(section["meta"]["references"]["out"], expected);
    // #1688: the section's labels combine the outbound and inbound answers' own labels.
    let incoming = &section["meta"]["references"]["in"]["completeness"];
    let labels = &section["meta"]["labels"];
    for warning in out["warnings"].as_array().unwrap() {
        assert!(
            labels["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|label| label["code"] == warning["code"]),
            "{warning}"
        );
    }
    assert_eq!(
        labels["partial"],
        out["partial"] == true || incoming["status"] == "partial"
    );
}

/// A file's governance equals `trellis_rules_for`; an app's checker rows and counts equal
/// `trellis_rules_check` for the app's files.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_parity_rules() {
    let checkout = Checkout::new().await;
    let mut explore = checkout.session(ToolSet::Explore);
    let mut all = checkout.session(ToolSet::All);
    let file = explore.explore(
        json!({"schemaVersion":1,"target":"src/lib.rs","aspects":["rules"],"detail":"full"}),
    );
    success(&file);
    let rules_for = all.ask(
        "trellis_rules_for",
        json!({"schemaVersion":1,"paths":["src/lib.rs"]}),
    );
    // #1705: Explore's limitations defer to its own targets, not to other tools.
    let mut governance = rows(section(&file, "rules"), "governance");
    let limitations = governance[0]["limitations"].take();
    let mut expected = rules_for["data"].clone();
    assert_eq!(
        limitations.as_array().unwrap().len(),
        expected["limitations"].take().as_array().unwrap().len()
    );
    assert!(
        !limitations.to_string().contains("trellis_"),
        "{limitations}"
    );
    assert_eq!(governance, [expected]);
    let app = explore.explore(json!({"schemaVersion":1,"target":"srv","kind":"app",
        "aspects":["rules"],"limit":50,"detail":"full"}));
    success(&app);
    let rules = section(&app, "rules");
    // The app's checker rows are the checker's answer for its member files.
    let members: Vec<_> = rows(rules, "governance")
        .iter()
        .map(|governance| governance["paths"][0]["path"].clone())
        .collect();
    assert_eq!(
        members,
        ["src/lib.rs", "src/main.rs", "src/outside.rs", "tests/it.rs"]
    );
    let check = all.ask(
        "trellis_rules_check",
        json!({"schemaVersion":1,"paths":members,"limit":50}),
    );
    for (tag, field) in [
        ("rule_instance", "instances"),
        ("rule_test_only", "testOnly"),
        ("rule_unassigned", "unassigned"),
        ("rule_external_package", "externalPackages"),
    ] {
        // #1705: a hint names the Explore call that explains the instance.
        let mut expected = check["data"][field].as_array().unwrap().clone();
        for row in &mut expected {
            if let Some(call) = row.get_mut("nextCall") {
                let explain = call["arguments"].clone();
                let mut instance = json!({"target":explain["target"]});
                if let Some(destination) = explain.get("destination") {
                    instance["destination"] = destination.clone();
                }
                *call = json!({"tool":"trellis_explore","arguments":{"schemaVersion":1,
                    "target":explain["rule"],"kind":"rule","instance":instance,
                    "limit":explain["limit"]}});
            }
        }
        assert_eq!(rows(rules, tag), expected, "{field}");
    }
    assert!(!rows(rules, "rule_instance").is_empty());
    // The whole header is the standalone answer's public data without its paged rows.
    let mut expected = check["data"].clone();
    for field in [
        "instances",
        "testOnly",
        "unassigned",
        "externalPackages",
        "semanticBases",
        "rulesFile",
        "page",
    ] {
        expected.as_object_mut().unwrap().remove(field);
    }
    assert_eq!(rules["meta"]["rules"]["check"], expected);
    assert_eq!(
        rules["meta"]["rules"]["rulesFile"],
        check["data"]["rulesFile"]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_parity_endpoints() {
    let (section, direct) = pair(
        json!({"schemaVersion":1,"target":"GET /health","aspects":["endpoints"]}),
        "endpoints",
        "trellis_endpoints",
        json!({"schemaVersion":1,"method":"GET","pathTemplate":"/health"}),
    )
    .await;
    let data = &direct["data"];
    assert_eq!(
        rows(&section, "endpoint"),
        *data["endpoints"].as_array().unwrap()
    );
    assert_eq!(data["endpoints"].as_array().unwrap().len(), 1);
    let query = &section["meta"]["endpoints"]["query"];
    for field in ["evidence", "extracted", "limitations"] {
        assert_eq!(query[field], data[field], "{field}");
    }
    assert_eq!(section["meta"]["labels"]["warnings"], direct["warnings"]);
    assert_eq!(section["meta"]["labels"]["partial"], direct["partial"]);
}

/// A symbol's source lines are W5's lines for its declaration's range, one row per line.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_parity_source() {
    let checkout = Checkout::new().await;
    let answer = checkout.session(ToolSet::Explore).explore(
        json!({"schemaVersion":1,"target":"src/lib.rs","aspects":["source"],"detail":"full"}),
    );
    success(&answer);
    let section = section(&answer, "source");
    let lines = rows(section, "source_line");
    assert_eq!(lines.len(), 5);
    assert_eq!(section["page"]["total"], 5);
    let mut all = checkout.session(ToolSet::All);
    for line in &lines {
        let number = line["startLine"].as_u64().unwrap();
        let direct = all.ask(
            "trellis_read_source",
            json!({"schemaVersion":1,"path":"src/lib.rs","startLine":number,"endLine":number}),
        );
        assert_eq!(*line, direct["data"], "line {number}");
    }
    let meta = &section["meta"]["source"];
    assert_eq!(meta["contentHash"], lines[0]["contentHash"]);
    assert_eq!(meta["totalLines"], 5);
    assert_eq!(
        (meta["startLine"].clone(), meta["endLine"].clone()),
        (json!(1), json!(5))
    );
}

/// #1634 review: a nested app's implicit layer (#1569) resolves as a `kind:"layer"` target,
/// and the root layer's configured dependency into it follows `may_use`, as the standalone
/// `trellis_rules_for` judges the same pair.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_parity_implicit_nested_layer() {
    let outer = "[package]\nname = \"outer\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
    let inner =
        "[package]\nname = \"inner\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[workspace]\n";
    for (may_use, allowed) in [("", false), ("may_use = { inner = [\"inner\"] }\n", true)] {
        let rules = format!(
            "version = 1\n[apps.core]\nroots = [\"src\"]\n{may_use}[layers.all]\napp = \"core\"\norder = 1\npaths = [\"src/**\"]\n"
        );
        let checkout = Checkout::with_files(&[
            ("Cargo.toml", outer),
            ("src/lib.rs", "pub fn shared() {}\n"),
            ("inner/Cargo.toml", inner),
            ("inner/src/lib.rs", "pub fn run() {}\n"),
            (".trellis/rules.toml", &rules),
        ])
        .await;
        let mut explore = checkout.session(ToolSet::Explore);
        let mut all = checkout.session(ToolSet::All);
        let layer = explore.explore(
            json!({"schemaVersion":1,"target":"inner","kind":"layer","aspects":["rules"]}),
        );
        success(&layer);
        assert_eq!(layer["data"]["resolved"]["kind"], "layer", "{layer}");
        let root = explore
            .explore(json!({"schemaVersion":1,"target":"all","kind":"layer","aspects":["rules"]}));
        success(&root);
        let into_inner = rows(section(&root, "rules"), "configured_dependency")
            .into_iter()
            .filter(|row| row["destination"]["name"] == "inner")
            .count();
        assert_eq!(into_inner, usize::from(allowed), "{root}");
        let rules_for = all.ask(
            "trellis_rules_for",
            json!({"schemaVersion":1,"paths":["src/lib.rs"]}),
        );
        let verdict = rules_for["data"]["paths"][0]["references"]
            .as_array()
            .unwrap()
            .iter()
            .find(|group| {
                group["layers"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("inner"))
            })
            .cloned()
            .unwrap();
        assert_eq!(
            verdict["key"],
            if allowed { "may_use" } else { "cross_app" },
            "{rules_for}"
        );
    }
}
