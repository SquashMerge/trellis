#![cfg(feature = "test-support")]
//! What a full-detail section carries for each aspect (#1584).
use crate::explore_catalog::{Checkout, rows, section, success};
use serde_json::{Value, json};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_workspace_1775_declaration_states() {
    let temp = tempfile::tempdir().unwrap();
    let (identity, topology) = crate::mcp_protocol::published_inactive_checkout(
        temp.path(),
        &crate::explore_catalog::files(),
    );
    let (checkout, _release) = Checkout::held(temp, identity, topology).await;
    let scheduler = checkout.runtime().await.browser_scheduler().unwrap();
    let (reached, build) = crate::explore_catalog::hold_build(&scheduler);
    let mut build = Some(build);
    let mut explore = checkout.session();
    for expected in ["building", "ready", "invalidRules"] {
        if expected == "ready" {
            // #2182: the first answer asked for the build without waiting for it.
            reached
                .recv_timeout(trellis::testing::HANG_BACKSTOP)
                .unwrap();
            // Asking again while it runs starts no other.
            let again = explore.explore(json!({"schemaVersion":1,"target":".","kind":"workspace"}));
            let apps = &section(&again, "declaration")["meta"]["workspace"]["apps"];
            assert_eq!(apps["state"], "building", "{again}");
            assert_eq!(scheduler.architecture_builds_for_tests(), 1);
            drop(build.take());
            let scheduler = scheduler.clone();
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
        assert_eq!(answer["catchingUp"], true);
        let declaration = section(&answer, "declaration");
        assert_eq!(rows(declaration, "language").len(), 5);
        let status = &rows(declaration, "workspace_status")[0];
        assert_eq!(status["toolVersion"], trellis::mcp::catalog::TOOL_VERSION);
        assert!(status["watcherDegraded"].is_boolean() && status["searchIndex"].is_object());
        assert_eq!(status["indexState"], "ready");
        assert_eq!(status["progress"], Value::Null);
        assert!(declaration["meta"]["workspace"]["limits"].is_object());
        assert_eq!(declaration["meta"]["workspace"]["apps"]["state"], expected);
        let apps = rows(declaration, "app");
        if expected == "ready" {
            let names: Vec<_> = apps.iter().map(|row| row["app"]["name"].clone()).collect();
            assert_eq!(names, ["srv", "web"], "{answer}");
            assert_eq!(rows(declaration, "no_app").len(), 1, "{answer}");
            let compact =
                explore.explore(json!({"schemaVersion":1,"target":".","kind":"workspace"}));
            for language in rows(section(&compact, "declaration"), "language") {
                for field in language["semantic"].as_object().unwrap().keys() {
                    assert!(["available", "documentStatus", "freshness"].contains(&field.as_str()));
                }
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
    let mut explore = checkout.session();
    let whole = explore.explore(json!({"schemaVersion":1,"target":".","kind":"workspace",
        "aspects":["endpoints"],"detail":"full","limit":50}));
    success(&whole);
    let expected = rows(section(&whole, "endpoints"), "endpoint");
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
    let not_extracted = checkout.session().explore(json!({"schemaVersion":1,
        "target":".","kind":"workspace","aspects":["endpoints"]}));
    success(&not_extracted);
    assert_eq!(
        section(&not_extracted, "endpoints")["meta"]["endpoints"]["query"]["extracted"],
        false
    );
    assert!(rows(section(&not_extracted, "endpoints"), "endpoint").is_empty());
}

/// A full call section's rows, proofs and labels state the fixture's calls.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_parity_calls() {
    let checkout = Checkout::new().await;
    let mut session = checkout.session();
    let mut read = |target: &str, aspect: &str| {
        let answer = session.explore(json!({"schemaVersion":1,"target":target,
            "aspects":[aspect],"detail":"full","limit":50}));
        success(&answer);
        section(&answer, aspect).clone()
    };
    let declared = read("src/lib.rs::target", "declaration");
    let declarations = rows(&declared, "declaration");
    assert_eq!(declarations.len(), 1);
    assert_eq!(declarations[0]["document"]["path"], "src/lib.rs");
    let declaration = &declarations[0]["value"]["declaration"];
    assert_eq!(declaration["name"], "target", "{declared}");
    assert_eq!(declared["meta"]["native"]["kind"], "declaration");

    let callers = read("src/lib.rs::target", "callers");
    let native = &callers["meta"]["native"];
    let listed = rows(&callers, "incoming_call");
    assert_eq!(listed.len(), 5, "{callers}");
    // Production and test callers keep their roles.
    let roles: Vec<_> = listed.iter().map(|row| row["callerRole"].clone()).collect();
    assert!(roles.contains(&json!("test")) && roles.contains(&json!("production")));
    assert_eq!(native["root"]["symbolId"], declaration["syntaxId"]);
    assert_eq!(native["incoming"]["bindingMatches"]["noTarget"], 5);
    assert!(native["outgoing"].is_null());

    let callees = read("src/lib.rs::caller", "callees");
    let native = &callees["meta"]["native"];
    let listed = rows(&callees, "outgoing_call");
    assert_eq!(listed.len(), 2, "{callees}");
    assert!(
        listed.iter().all(|row| row["calleeText"] == "target"),
        "{callees}"
    );
    assert_eq!(native["root"]["stableLookupKey"], "src/lib.rs::caller");
    assert!(native["incoming"].is_null());
    // Each section holds the proof of its own rows, and says that they are syntax only.
    for section in [&callers, &callees] {
        let native = &section["meta"]["native"];
        for table in ["documents", "coverage", "provenance"] {
            assert!(!native[table].as_array().unwrap().is_empty(), "{table}");
        }
        assert!(section["meta"]["labels"].to_string().contains("syntaxOnly"));
    }
}

/// A file's outgoing references are the whole answer for that path; its incoming references
/// are the checkout's edges whose target is the file.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_parity_references() {
    let checkout = Checkout::new().await;
    let answer = checkout.session().explore(
        json!({"schemaVersion":1,"target":"src/lib.rs","aspects":["references"],"detail":"full"}),
    );
    success(&answer);
    let section = section(&answer, "references");
    let out = checkout
        .whole("references", json!({"paths":["src/lib.rs"],"limit":5}))
        .await;
    let whole = checkout.whole("references", json!({"limit":5})).await;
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
        assert_eq!(view("out", tag), *out[field].as_array().unwrap(), "{field}");
    }
    for (tag, field) in [
        ("reference_production", "production"),
        ("reference_test", "tests"),
    ] {
        let expected: Vec<_> = whole[field]
            .as_array()
            .unwrap()
            .iter()
            .filter(|edge| edge["target"]["path"] == "src/lib.rs")
            .cloned()
            .collect();
        assert_eq!(view("in", tag), expected, "{field}");
    }
    assert!(!view("in", "reference_production").is_empty());
    // The header is the whole answer without its paged rows.
    let mut expected = out.clone();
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
    expected["groupBy"] = json!("file");
    let mut header = section["meta"]["references"]["out"].clone();
    let completeness = header.as_object_mut().unwrap().remove("completeness");
    assert_eq!(header, expected);
    // #1688: the section's labels combine the outbound and inbound answers' own labels.
    let incoming = &section["meta"]["references"]["in"]["completeness"];
    let labels = &section["meta"]["labels"];
    assert_eq!(
        labels["partial"],
        completeness.unwrap()["status"] == "partial" || incoming["status"] == "partial"
    );
}

/// A file's governance names its app, layer and verdicts; an app's checker rows and counts are
/// the rule check's for the app.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_parity_rules() {
    let checkout = Checkout::new().await;
    let mut explore = checkout.session();
    let file = explore.explore(
        json!({"schemaVersion":1,"target":"src/lib.rs","aspects":["rules"],"detail":"full"}),
    );
    success(&file);
    let governance = rows(section(&file, "rules"), "governance");
    assert_eq!(governance.len(), 1, "{file}");
    assert_eq!(
        governance[0]["paths"][0]["layer"]["name"], "server",
        "{file}"
    );
    // #1705: Explore's limitations defer to its own targets, not to other tools.
    let limitations = governance[0]["limitations"].to_string();
    assert!(!limitations.contains("trellis_"), "{limitations}");
    let app = explore.explore(json!({"schemaVersion":1,"target":"srv","kind":"app",
        "aspects":["rules"],"limit":50,"detail":"full"}));
    success(&app);
    let rules = section(&app, "rules");
    let members: Vec<_> = rows(rules, "governance")
        .iter()
        .map(|governance| governance["paths"][0]["path"].clone())
        .collect();
    assert_eq!(
        members,
        ["src/lib.rs", "src/main.rs", "src/outside.rs", "tests/it.rs"]
    );
    // #1783: the app's own check rows, over every source.
    let check = checkout.whole("check", json!({"app":"srv"})).await;
    for (tag, field) in [
        ("rule_instance", "instances"),
        ("rule_test_only", "testOnly"),
        ("rule_unassigned", "unassigned"),
        ("rule_external_package", "externalPackages"),
    ] {
        let expected = check[field].as_array().unwrap();
        let mut listed = rows(rules, tag);
        for row in &mut listed {
            // #1705: a hint names the Explore call that explains the instance.
            if let Some(call) = row.as_object_mut().unwrap().remove("nextCall") {
                assert_eq!(call["tool"], "trellis_explore", "{call}");
                assert_eq!(call["arguments"]["target"], row["rule"], "{call}");
                assert_eq!(
                    call["arguments"]["instance"]["target"], row["target"],
                    "{call}"
                );
            }
        }
        assert_eq!(listed, *expected, "{field}");
    }
    assert!(!rows(rules, "rule_instance").is_empty());
    // The header is the whole answer without its paged rows.
    let mut expected = check.clone();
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
    assert_eq!(rules["meta"]["rules"]["rulesFile"], check["rulesFile"]);
}

/// A file's source is one row per line, each with its text and the file's hash.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_parity_source() {
    let checkout = Checkout::new().await;
    let answer = checkout.session().explore(
        json!({"schemaVersion":1,"target":"src/lib.rs","aspects":["source"],"detail":"full"}),
    );
    success(&answer);
    let section = section(&answer, "source");
    let lines = rows(section, "source_line");
    assert_eq!(lines.len(), 5);
    assert_eq!(section["page"]["total"], 5);
    let source = std::fs::read_to_string(checkout.identity.root.join("src/lib.rs")).unwrap();
    for ((line, text), number) in lines.iter().zip(source.split_inclusive('\n')).zip(1..) {
        assert_eq!(line["startLine"], number, "{line}");
        assert_eq!(line["text"], text, "{line}");
        assert_eq!(line["contentHash"], lines[0]["contentHash"], "{line}");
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
/// and the root layer's configured dependency into it follows `may_use`, as a file's rules
/// judge the same pair.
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
        let mut explore = checkout.session();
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
            .filter(|row| row["destination"] == "inner")
            .count();
        assert_eq!(into_inner, usize::from(allowed), "{root}");
        let file = explore.explore(json!({"schemaVersion":1,"target":"src/lib.rs",
            "aspects":["rules"],"detail":"full"}));
        let governance = rows(section(&file, "rules"), "governance");
        let verdict = governance[0]["paths"][0]["references"]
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
            "{file}"
        );
    }
}
