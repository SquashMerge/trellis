#![cfg(feature = "test-support")]
//! #1783: what Explore needed to answer every classic question about rules, routes and
//! files that are not indexed yet.
use crate::explore_catalog::{Checkout, Session, files, rows, section, success};
use crate::mcp_protocol::published_inactive_checkout;
use serde_json::{Value, json};
use trellis::mcp::catalog::ToolSet;

const CHECKER: [(&str, &str); 4] = [
    ("rule_instance", "instances"),
    ("rule_test_only", "testOnly"),
    ("rule_unassigned", "unassigned"),
    ("rule_external_package", "externalPackages"),
];

fn without_hint(mut rows: Vec<Value>) -> Vec<Value> {
    for row in &mut rows {
        if let Some(row) = row.as_object_mut() {
            row.remove("nextCall");
            row.remove("list");
        }
    }
    rows
}

/// Every row of one section, over as many pinned pages as it takes.
fn every_row(session: &mut Session, mut arguments: Value) -> Value {
    let first = session.explore(arguments.clone());
    let aspect = arguments["aspects"][0].as_str().unwrap().to_owned();
    let mut whole = section(&first, &aspect).clone();
    arguments["expectedBasis"] = first["basis"].clone();
    let mut next = whole["page"]["nextOffset"].clone();
    while !next.is_null() {
        arguments["offset"] = next;
        let answer = session.explore(arguments.clone());
        let page = section(&answer, &aspect);
        whole["rows"]
            .as_array_mut()
            .unwrap()
            .extend(page["rows"].as_array().unwrap().clone());
        next = page["page"]["nextOffset"].clone();
    }
    whole
}

/// An app target's checker rows are `rules_check(app)`'s: its #784 bucket, which has an
/// instance whose source is in no app by its destination. `paths` still selects sources.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_app_rules_equal_the_classic_app_bucket() {
    let files = [
        (
            "web/package.json",
            "{\"name\":\"web\",\"dependencies\":{\"react\":\"18.0.0\"}}\n",
        ),
        ("admin/package.json", "{\"name\":\"admin\"}\n"),
        (
            "web/ui/view.js",
            "import '../core/model.js';\nimport '../../lib/util.js';\nimport React from 'react';\n",
        ),
        (
            "web/core/model.js",
            "import '../ui/view.js';\nexport const m = 1;\n",
        ),
        ("web/loose.js", "export const l = 1;\n"),
        ("admin/main.js", "import '../web/ui/view.js';\n"),
        (
            "lib/util.js",
            "import '../web/ui/view.js';\nexport const u = 1;\n",
        ),
        (
            ".trellis/rules.toml",
            "version = 1\n\
             [layers.ui]\napp = \"web\"\norder = 1\npaths = [\"web/ui/**\"]\n\
             [layers.core]\napp = \"web\"\norder = 2\npaths = [\"web/core/**\"]\n\
             [layers.admin]\napp = \"admin\"\norder = 1\npaths = [\"admin/**\"]\n\
             [layers.lib]\nshared = true\napps = [\"web\", \"admin\"]\npaths = [\"lib/**\"]\n",
        ),
    ];
    let checkout = Checkout::with_files(&files).await;
    let mut explore = checkout.session(ToolSet::Explore);
    let mut direct = checkout.session(ToolSet::Default);
    let mut from_outside = false;
    let mut external = 0;
    for app in ["web", "admin"] {
        for paths in [
            json!([]),
            json!(["lib/**", "web/core/**"]),
            json!(["admin/**"]),
        ] {
            let rules = every_row(
                &mut explore,
                json!({"schemaVersion":1,"target":app,"kind":"app",
                    "aspects":["rules"],"paths":paths,"limit":50,"detail":"full"}),
            );
            let mut arguments = json!({"schemaVersion":1,"app":app,"limit":50});
            if paths != json!([]) {
                arguments["paths"] = paths.clone();
            }
            let check = direct.ask("trellis_rules_check", arguments);
            assert!(check.get("error").is_none(), "{check}");
            for (tag, field) in CHECKER {
                let expected = without_hint(check["data"][field].as_array().unwrap().clone());
                if field == "instances" {
                    from_outside |= app == "web"
                        && expected
                            .iter()
                            .any(|row| row["target"]["path"] == "lib/util.js");
                }
                if field == "externalPackages" {
                    external += expected.len();
                    // A package is never also an unassigned file.
                    assert!(
                        !rows(&rules, "rule_unassigned")
                            .iter()
                            .any(|row| { row.to_string().contains("react") })
                    );
                }
                assert_eq!(
                    without_hint(rows(&rules, tag)),
                    expected,
                    "{app} {paths} {field}"
                );
            }
            for field in ["counts", "testCounts", "apps", "noApp"] {
                assert_eq!(
                    rules["meta"]["rules"]["check"][field], check["data"][field],
                    "{app} {paths} {field}"
                );
            }
        }
    }
    assert!(from_outside, "an instance is the app's by its destination");
    assert!(external > 0, "an app's external package is listed");
}

/// An app's `endpoints` section keeps a route whose only site in the app is past the five
/// sampled ones, as `trellis_endpoints(app)` does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_app_endpoints_keep_an_unsampled_client() {
    let mut files = files();
    let clients: Vec<_> = (0..8)
        .map(|index| {
            (
                format!("web/client{index}.js"),
                format!("export function call{index}() {{ fetch('/health'); }}\n"),
            )
        })
        .collect();
    files.extend(
        clients
            .iter()
            .map(|(path, text)| (path.as_str(), text.as_str())),
    );
    files.push(("zed/package.json", "{\"name\":\"zed\"}\n"));
    files.push((
        "zed/last.js",
        "export function last() { fetch('/health'); }\n",
    ));
    files.retain(|(path, _)| *path != ".trellis/rules.toml");
    let checkout = Checkout::with_files(&files).await;
    let answer = checkout
        .session(ToolSet::Explore)
        .explore(json!({"schemaVersion":1,
        "target":"zed","kind":"app","aspects":["endpoints"],"limit":50,"detail":"full"}));
    success(&answer);
    let direct = checkout.session(ToolSet::Default).ask(
        "trellis_endpoints",
        json!({"schemaVersion":1,"app":"zed","limit":50}),
    );
    let expected = direct["data"]["endpoints"].as_array().unwrap();
    assert_eq!(rows(section(&answer, "endpoints"), "endpoint"), *expected);
    let health = expected
        .iter()
        .find(|row| row["pathTemplate"] == "/health")
        .expect("the route zed calls");
    assert!(health["callSiteCount"].as_u64().unwrap() > 5);
    assert!(
        health["callSites"]
            .as_array()
            .unwrap()
            .iter()
            .all(|site| site["path"] != "zed/last.js")
    );
}

/// Routes that share a literal are told apart by `identity`, at one basis and rules file.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_endpoint_instance_selects_one_route() {
    let mut files = files();
    let server = "import express from 'express';\nconst app = express();\napp.get('/twice', (req, res) => res.send('ok'));\n";
    files.push(("web/one.js", server));
    files.push(("web/two.js", server));
    let checkout = Checkout::with_files(&files).await;
    let mut session = checkout.session(ToolSet::Explore);
    let ambiguous = session.explore(json!({"schemaVersion":1,"target":"GET /twice"}));
    success(&ambiguous);
    let candidates = ambiguous["data"]["candidates"].as_array().unwrap().clone();
    assert!(candidates.len() >= 2, "{ambiguous}");
    let note = candidates[0]["note"].as_str().unwrap();
    for word in ["instance", "identity", "expectedBasis", "endpoint"] {
        assert!(note.contains(word), "{note}");
    }
    let basis = &ambiguous["basis"];
    let select = |identity: &Value| {
        json!({"schemaVersion":1,"target":"GET /twice","kind":"endpoint","instance":identity,
            "expectedBasis":basis,"aspects":["endpoints"],"detail":"full"})
    };
    let mut handlers = std::collections::BTreeSet::new();
    for candidate in &candidates {
        let answer = session.explore(select(&candidate["identity"]));
        success(&answer);
        assert_eq!(
            answer["data"]["resolved"]["identity"],
            candidate["identity"]
        );
        let routes = rows(section(&answer, "endpoints"), "endpoint");
        assert_eq!(routes.len(), 1, "{answer}");
        handlers.insert(routes[0].to_string());
    }
    assert_eq!(handlers.len(), candidates.len(), "each is its own route");

    let mut unpinned = select(&candidates[0]["identity"]);
    unpinned.as_object_mut().unwrap().remove("expectedBasis");
    let answer = session.explore(unpinned);
    assert_eq!(answer["error"]["code"], "invalid_request", "{answer}");
    // The ordinal of a route with another literal.
    let mut other = candidates[0]["identity"].clone();
    let health = session.explore(json!({"schemaVersion":1,"target":"GET /health"}));
    other["ordinal"] = health["data"]["resolved"]["identity"]["ordinal"].clone();
    let answer = session.explore(select(&other));
    assert_eq!(answer["error"]["code"], "not_found", "{answer}");
    // Ordinals are the captured rules file's.
    let rules = checkout.identity.root.join(".trellis/rules.toml");
    let changed = format!("{}# edited\n", std::fs::read_to_string(&rules).unwrap());
    std::fs::write(rules, changed).unwrap();
    let answer = session.explore(select(&candidates[0]["identity"]));
    assert_eq!(answer["error"]["code"], "revision_conflict", "{answer}");
    // Nor is it one of a checkout without a rules file.
    let unconfigured = json!({"ordinal":candidates[0]["identity"]["ordinal"],
        "configuration":null});
    let answer = session.explore(select(&unconfigured));
    assert_eq!(answer["error"]["code"], "revision_conflict", "{answer}");

    // Without a rules file the configuration is null, and any other is another file's.
    files.retain(|(path, _)| *path != ".trellis/rules.toml");
    let checkout = Checkout::with_files(&files).await;
    let mut session = checkout.session(ToolSet::Explore);
    let ambiguous = session.explore(json!({"schemaVersion":1,"target":"GET /twice"}));
    success(&ambiguous);
    let identity = &ambiguous["data"]["candidates"][0]["identity"];
    assert!(identity["configuration"].is_null(), "{identity}");
    let select = |identity: &Value| {
        json!({"schemaVersion":1,"target":"GET /twice","kind":"endpoint","instance":identity,
            "expectedBasis":ambiguous["basis"]})
    };
    let answer = session.explore(select(identity));
    success(&answer);
    assert_eq!(answer["data"]["resolved"]["identity"], *identity);
    let configured = json!({"ordinal":identity["ordinal"],
        "configuration":candidates[0]["identity"]["configuration"]});
    let answer = session.explore(select(&configured));
    assert_eq!(answer["error"]["code"], "revision_conflict", "{answer}");
}

fn prospective(session: &mut Session, fields: Value) -> Value {
    let mut arguments = json!({"schemaVersion":1,"kind":"file"});
    arguments
        .as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    session.explore(arguments)
}

/// A valid path the index does not hold is a file about to be written: its rules, and only
/// those, as `trellis_rules_for` answers them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_prospective_file_answers_its_rules() {
    let checkout = Checkout::new().await;
    let mut session = checkout.session(ToolSet::Explore);
    let mut direct = checkout.session(ToolSet::Default);
    let answer = prospective(
        &mut session,
        json!({"target":"src/new/handler.rs","detail":"full"}),
    );
    success(&answer);
    let resolved = &answer["data"]["resolved"];
    assert_eq!(resolved["kind"], "file");
    assert_eq!(
        resolved["identity"],
        json!({"path":"src/new/handler.rs","indexed":false})
    );
    assert_eq!(answer["partial"], false, "{answer}");
    let expected = direct.ask(
        "trellis_rules_for",
        json!({"schemaVersion":1,"paths":["src/new/handler.rs"]}),
    );
    let mut governance = rows(section(&answer, "rules"), "governance");
    assert_eq!(governance.len(), 1);
    assert_eq!(governance[0]["paths"][0]["indexed"], false);
    assert_eq!(governance[0]["paths"][0]["layer"]["name"], "server");
    let mut expected = expected["data"].clone();
    for value in [&mut governance[0], &mut expected] {
        value.as_object_mut().unwrap().remove("limitations");
    }
    assert_eq!(governance[0], expected);

    // Every other aspect needs a file the index holds.
    let mixed = prospective(
        &mut session,
        json!({"target":"src/new.rs","aspects":["source","rules","callers"]}),
    );
    success(&mixed);
    assert_eq!(mixed["data"]["sections"].as_array().unwrap().len(), 1);
    for aspect in ["source", "callers"] {
        assert!(
            mixed["data"]["omitted"]
                .as_array()
                .unwrap()
                .contains(&json!({"aspect":aspect,"reason":"not_applicable"}))
        );
    }
    let excluded = prospective(
        &mut session,
        json!({"target":"src/new.rs","paths":["web/**"]}),
    );
    success(&excluded);
    assert_eq!(section(&excluded, "rules")["rows"], json!([]));
    assert_eq!(section(&excluded, "rules")["page"]["total"], 0);

    for target in [
        "src/*.rs",
        "src/?.rs",
        "../out.rs",
        "/abs.rs",
        "src//a.rs",
        "./a.rs",
        "src\\a.rs",
        "src/",
        "src/\u{0}.rs",
    ] {
        let answer = prospective(&mut session, json!({"target":target}));
        assert_eq!(answer["error"]["code"], "invalid_request", "{answer}");
        assert!(
            answer["error"]["message"]
                .as_str()
                .unwrap()
                .contains("`target`")
        );
    }
    let long = prospective(&mut session, json!({"target":"a".repeat(4097)}));
    assert_eq!(long["error"]["code"], "invalid_request", "{long}");

    // Without a kind the path is a miss that names the file as its last candidate.
    let miss = session.explore(json!({"schemaVersion":1,"target":"src/new/handler.rs"}));
    assert_eq!(miss["error"]["code"], "not_found", "{miss}");
    assert_eq!(
        miss["error"]["candidates"]
            .as_array()
            .unwrap()
            .last()
            .unwrap(),
        &json!({"kind":"file","target":"src/new/handler.rs"})
    );

    // The rules file is read live, and its failures are rules_for's.
    let rules = checkout.identity.root.join(".trellis/rules.toml");
    std::fs::write(&rules, "version = \"one\"\n").unwrap();
    // Also when `paths` leaves the file out.
    let either = [
        json!({"target":"src/new.rs"}),
        json!({"target":"src/new.rs","paths":["web/**"]}),
    ];
    for fields in &either {
        let answer = prospective(&mut session, fields.clone());
        assert_eq!(answer["error"]["code"], "invalid_rules", "{answer}");
    }
    std::fs::remove_file(&rules).unwrap();
    for fields in &either {
        let answer = prospective(&mut session, fields.clone());
        assert_eq!(answer["error"]["code"], "rules_not_found", "{answer}");
    }

    // An indexed file fails the same way.
    let unruled = Checkout::with_files(&[("src/lib.rs", "pub fn f() {}\n")]).await;
    let mut session = unruled.session(ToolSet::Explore);
    for target in ["src/lib.rs", "src/new.rs"] {
        let answer = prospective(
            &mut session,
            json!({"target":target,"paths":["web/**"],"aspects":["rules"]}),
        );
        assert_eq!(answer["error"]["code"], "rules_not_found", "{answer}");
    }
}

/// #1569: the head's manifests decide which nested Cargo workspaces are apps, and a nested
/// rules file governs a file about to be written there, as `trellis_rules_for` answers.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_prospective_file_in_a_nested_app() {
    let mut files = files();
    files.push((
        "drivers/probe/Cargo.toml",
        "[package]\nname = \"probe\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[workspace]\n",
    ));
    files.push(("drivers/probe/src/main.rs", "fn main() {}\n"));
    files.push((
        "drivers/probe/.trellis/rules.toml",
        "version = 1\n[layers.entry]\norder = 1\npaths = [\"src/**\"]\n",
    ));
    let checkout = Checkout::with_files(&files).await;
    let path = "drivers/probe/src/new.rs";
    let answer = prospective(
        &mut checkout.session(ToolSet::Explore),
        json!({"target":path,"detail":"full"}),
    );
    success(&answer);
    let direct = checkout.session(ToolSet::Default).ask(
        "trellis_rules_for",
        json!({"schemaVersion":1,"paths":[path]}),
    );
    let governance = rows(section(&answer, "rules"), "governance");
    assert_eq!(governance[0]["paths"], direct["data"]["paths"]);
    assert_eq!(
        governance[0]["paths"][0]["scope"]["root"], "drivers/probe",
        "{answer}"
    );
}

/// Before the architecture is built, a prospective file still answers.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_prospective_file_needs_no_core() {
    let temp = tempfile::tempdir().unwrap();
    let (identity, topology) = published_inactive_checkout(temp.path(), &files());
    let (checkout, _release) = Checkout::held(temp, identity, topology).await;
    let answer = prospective(
        &mut checkout.session(ToolSet::Explore),
        json!({"target":"src/new.rs"}),
    );
    success(&answer);
    assert_eq!(rows(section(&answer, "rules"), "governance").len(), 1);
}
