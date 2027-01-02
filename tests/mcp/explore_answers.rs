#![cfg(feature = "test-support")]
//! #1783: Explore's answers about rules, routes and files that are not indexed yet.
use crate::explore_catalog::{Checkout, Session, files, rows, section, success};
use crate::mcp_protocol::published_inactive_checkout;
use serde_json::{Value, json};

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

/// An app target's checker rows are the rule check's for the app: its #784 bucket, which has an
/// instance whose source is in no app by its destination. `paths` still selects sources.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_app_rules_equal_the_apps_check() {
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
    let mut explore = checkout.session();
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
            let mut arguments = json!({"app":app});
            if paths != json!([]) {
                arguments["paths"] = paths.clone();
            }
            let check = checkout.whole("check", arguments).await;
            for (tag, field) in CHECKER {
                let expected = without_hint(check[field].as_array().unwrap().clone());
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
                    rules["meta"]["rules"]["check"][field], check[field],
                    "{app} {paths} {field}"
                );
            }
        }
    }
    assert!(from_outside, "an instance is the app's by its destination");
    assert!(external > 0, "an app's external package is listed");
}

/// An app's `endpoints` section keeps a route whose only site in the app is past the five
/// sampled ones.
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
    let answer = checkout.session().explore(json!({"schemaVersion":1,
        "target":"zed","kind":"app","aspects":["endpoints"],"limit":50,"detail":"full"}));
    success(&answer);
    let expected = rows(section(&answer, "endpoints"), "endpoint");
    assert_eq!(expected.len(), 1, "zed calls one route: {answer}");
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
    let mut session = checkout.session();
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
    let mut session = checkout.session();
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
/// those.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_prospective_file_answers_its_rules() {
    let checkout = Checkout::new().await;
    let mut session = checkout.session();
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
    let governance = rows(section(&answer, "rules"), "governance");
    assert_eq!(governance.len(), 1);
    assert_eq!(governance[0]["paths"][0]["indexed"], false);
    assert_eq!(governance[0]["paths"][0]["layer"]["name"], "server");
    // The layers and external packages are the same as for an indexed file of its layer.
    let indexed = session.explore(json!({"schemaVersion":1,"target":"src/lib.rs",
        "aspects":["rules"],"detail":"full"}));
    let indexed = &rows(section(&indexed, "rules"), "governance")[0]["paths"][0];
    assert_eq!(indexed["indexed"], true);
    assert_eq!(governance[0]["paths"][0]["layer"], indexed["layer"]);
    assert_eq!(
        governance[0]["paths"][0]["references"],
        indexed["references"]
    );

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

    // The rules file is read live, and its failures are typed.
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
        assert_eq!(left_out(&answer), RULES_NOT_FOUND, "{answer}");
        assert_eq!(answer["data"]["sections"], json!([]));
        assert_eq!(answer["data"]["resolved"]["identity"]["indexed"], false);
    }
}

const RULES_NOT_FOUND: [(&str, &str); 1] = [("rules", "rules_not_found")];

/// What a successful answer leaves out although it was asked for, with the reasons.
fn left_out(answer: &Value) -> Vec<(&str, &str)> {
    success(answer);
    answer["data"]["omitted"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["reason"] != "not_requested")
        .map(|entry| {
            (
                entry["aspect"].as_str().unwrap(),
                entry["reason"].as_str().unwrap(),
            )
        })
        .collect()
}

fn sections(answer: &Value) -> Vec<&str> {
    answer["data"]["sections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|section| section["aspect"].as_str().unwrap())
        .collect()
}

/// #1940: without a rules file a plain call for a file or directory answers, although `rules`
/// is among its defaults. So does every other call that asks for `rules`, except for a rule.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_missing_rules_file_leaves_out_the_rules_and_nothing_else() {
    let mut files = files();
    files.retain(|(path, _)| *path != ".trellis/rules.toml");
    let checkout = Checkout::with_files(&files).await;
    let mut session = checkout.session();
    for (target, kind, aspects, answered) in [
        ("src/lib.rs", None, None, &["declaration", "references"][..]),
        ("src", None, None, &["declaration", "references"]),
        ("web", Some("app"), None, &[]),
        (
            ".",
            Some("workspace"),
            Some(&["rules", "structure"][..]),
            &["structure"],
        ),
        (".", Some("workspace"), Some(&["rules"]), &[]),
        (
            "src/lib.rs::caller",
            Some("symbol"),
            Some(&["declaration", "rules"]),
            &["declaration"],
        ),
        (
            "src/lib.rs",
            Some("file"),
            Some(&["source", "rules"]),
            &["source"],
        ),
        (
            "GET /health",
            Some("endpoint"),
            Some(&["rules", "endpoints"]),
            &["endpoints"],
        ),
        ("src/new.rs", Some("file"), None, &[]),
    ] {
        for detail in ["compact", "full"] {
            let mut call = json!({"schemaVersion":1,"target":target,"detail":detail});
            if let Some(kind) = kind {
                call["kind"] = json!(kind);
            }
            if let Some(aspects) = aspects {
                call["aspects"] = json!(aspects);
            }
            let answer = session.explore(call);
            assert_eq!(left_out(&answer), RULES_NOT_FOUND, "{target}: {answer}");
            assert_eq!(sections(&answer), answered, "{target}: {answer}");
        }
    }
    // Asked about a rule, there is nothing else to answer, whatever the aspects (#1953).
    for call in [
        json!({"schemaVersion":1,"target":"$layers","kind":"rule","aspects":["source"]}),
        json!({"schemaVersion":1,"target":"$layers","aspects":["source"]}),
        json!({"schemaVersion":1,"target":"$layers"}),
    ] {
        let rule = session.explore(call);
        assert_eq!(rule["error"]["code"], "rules_not_found", "{rule}");
    }
    let rule = session.explore(json!({"schemaVersion":1,"target":"$layers","kind":"rule"}));
    assert_eq!(rule["error"]["code"], "rules_not_found", "{rule}");
    // #769: the message names the prompt that drafts the missing file.
    let message = rule["error"]["message"].as_str().unwrap();
    for hint in [
        ".trellis/rules.toml",
        "`trellis_propose_rules`",
        "/mcp__trellis__trellis_propose_rules",
    ] {
        assert!(message.contains(hint), "{message}");
    }
    // A file that can't be parsed is no missing one.
    let rules = checkout.identity.root.join(".trellis/rules.toml");
    std::fs::create_dir_all(rules.parent().unwrap()).unwrap();
    std::fs::write(rules, "version = [").unwrap();
    for call in [
        json!({"schemaVersion":1,"target":"src/lib.rs"}),
        json!({"schemaVersion":1,"target":"src"}),
        json!({"schemaVersion":1,"target":".","kind":"workspace","aspects":["rules","structure"]}),
        json!({"schemaVersion":1,"target":"src/lib.rs::caller","kind":"symbol",
            "aspects":["declaration","rules"]}),
    ] {
        let answer = session.explore(call);
        assert_eq!(answer["error"]["code"], "invalid_rules", "{answer}");
    }
}

/// #1940: that there is no rules file is known before the architecture is built.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_missing_rules_file_waits_for_no_build() {
    use std::sync::{Arc, Mutex, mpsc};
    let checkout = Checkout::new().await;
    let runtime = checkout.runtime().await;
    let scheduler = runtime.browser_scheduler().unwrap();
    let (entered, reached) = mpsc::channel();
    let (release, held) = mpsc::channel::<()>();
    let held = Mutex::new(held);
    scheduler.set_architecture_hook_for_tests(Arc::new(move |point| {
        if point == "architecture_apps" {
            let _ = entered.send(());
            let _ = held
                .lock()
                .unwrap()
                .recv_timeout(trellis::testing::HANG_BACKSTOP);
        }
    }));
    // Without its rules file the checkout needs another core, which stays in its last step.
    std::fs::remove_file(checkout.identity.root.join(".trellis/rules.toml")).unwrap();
    scheduler.architecture_hint();
    reached
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .unwrap();
    // A call that finds the core building spends its wait at once, but not its answer reserve.
    let clock = Arc::downgrade(&runtime);
    runtime.set_mcp_building_gate_for_tests(Arc::new(move || {
        clock
            .upgrade()
            .unwrap()
            .advance_mcp_clock_for_tests(std::time::Duration::from_secs(4));
    }));
    let clock = runtime.clone();
    let mut session = checkout.hooked(trellis::mcp::TransportHooksForTests {
        paused_clock_for_tests: Some(Arc::new(move || clock.mcp_call_clock_now_for_tests())),
        ..Default::default()
    });
    for (target, kind, aspects, answered) in [
        (
            ".",
            "workspace",
            &["declaration", "rules"][..],
            &["declaration"][..],
        ),
        ("src/lib.rs", "file", &["rules"], &[]),
        ("src", "directory", &["rules", "metrics"], &["metrics"]),
        // It reads no rules, so the earlier core answers it.
        ("src", "directory", &["rules", "structure"], &["structure"]),
        ("src/new.rs", "file", &["rules"], &[]),
    ] {
        let answer = session
            .explore(json!({"schemaVersion":1,"target":target,"kind":kind,"aspects":aspects}));
        assert_eq!(left_out(&answer), RULES_NOT_FOUND, "{target}: {answer}");
        assert_eq!(sections(&answer), answered, "{target}: {answer}");
    }
    // #1953: that a rule target fails is known too, whatever its aspects.
    let instance = json!({"target":{"sourceSetId":"none","language":"rust",
        "path":"src/lib.rs","sid":"sid:v1:00000000000000000000000000000000"}});
    for mut call in [
        json!({"target":"$layers","kind":"rule"}),
        json!({"target":"$layers","kind":"rule","aspects":["source"]}),
        json!({"target":"$layers","kind":"rule","instance":instance}),
        json!({"target":"$layers","instance":instance}),
    ] {
        call["schemaVersion"] = json!(1);
        let answer = session.explore(call);
        assert_eq!(answer["error"]["code"], "rules_not_found", "{answer}");
    }
    // Without a kind, another target can still have a rule's name.
    let answer = session.explore(json!({"schemaVersion":1,"target":"$layers"}));
    assert_eq!(answer["error"]["code"], "building", "{answer}");
    // The message names only what waits: `rules` does where finding the target needs the core.
    for (target, kind, aspects, waiting) in [
        (
            ".",
            "workspace",
            &["rules", "structure"][..],
            "structure; rules can be asked for now",
        ),
        (
            "src/lib.rs",
            "file",
            &["references", "rules", "structure"],
            "references; rules can be asked for now",
        ),
        ("web", "app", &["rules", "structure"], "rules, structure"),
        // #1953: asked for alone, `structure` answers here from the earlier core, as above.
        (
            "src",
            "directory",
            &["declaration", "structure", "rules"],
            "declaration; rules can be asked for now",
        ),
    ] {
        let building = session
            .explore(json!({"schemaVersion":1,"target":target,"kind":kind,"aspects":aspects}));
        assert_eq!(building["error"]["code"], "building", "{building}");
        let message = building["error"]["message"].as_str().unwrap();
        assert!(
            message.ends_with(&format!(". Not ready: {waiting}")),
            "{target}: {message}"
        );
    }
    release.send(()).unwrap();
}

/// #1569: the head's manifests decide which nested Cargo workspaces are apps, and a nested
/// rules file governs a file about to be written there.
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
        &mut checkout.session(),
        json!({"target":path,"detail":"full"}),
    );
    success(&answer);
    let governance = rows(section(&answer, "rules"), "governance");
    assert_eq!(governance[0]["paths"][0]["path"], path, "{answer}");
    assert_eq!(
        governance[0]["paths"][0]["layer"]["name"], "drivers/probe:entry",
        "{answer}"
    );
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
    let answer = prospective(&mut checkout.session(), json!({"target":"src/new.rs"}));
    success(&answer);
    assert_eq!(rows(section(&answer, "rules"), "governance").len(), 1);
}

/// #2183: without `aspects`, a folder with more than 120 selected files answers with
/// `declaration` alone, and says how to ask for the rest.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_large_folder_answers_with_its_declaration_unless_aspects_are_named() {
    const NOTE: &str = "More than 120 files are selected, so only `declaration` was read. Ask for \
                        another section with `aspects`, one at a time, or select at most 120 \
                        files with `paths`.";
    const ALL: [&str; 3] = ["declaration", "references", "rules"];
    let names: Vec<_> = (0..120)
        .map(|at| format!("lib/f{at:03}.js"))
        .chain(["lib/below/last.js".to_owned()])
        .collect();
    let mut files: Vec<_> = names
        .iter()
        .map(|name| (name.as_str(), "export function f() {}\n"))
        .collect();
    files.push(("package.json", "{\"name\":\"web\"}\n"));
    let mut ruled = files.clone();
    let rules = "version = 1\n[layers.web]\napp = \"web\"\norder = 1\npaths = [\"lib/**\"]\n";
    ruled.push((".trellis/rules.toml", rules));
    let call = |detail: &str, more: Value| {
        let mut call = json!({"schemaVersion":1,"target":"lib","detail":detail});
        call.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        call
    };
    let noted = |answer: &Value| -> Vec<Value> {
        let omitted = answer["data"]["omitted"].as_array().unwrap();
        omitted
            .iter()
            .filter(|entry| entry.get("note").is_some())
            .cloned()
            .collect()
    };

    let checkout = Checkout::with_files(&ruled).await;
    let mut session = checkout.session();
    for more in [
        json!({}),
        json!({"kind":"directory"}),
        json!({"paths":["lib/**"]}),
        json!({"paths":[]}),
    ] {
        let full = session.explore(call("full", more.clone()));
        assert!(left_out(&full).is_empty(), "{full}");
        assert_eq!(sections(&full), ["declaration"], "{full}");
        assert_eq!(
            noted(&full),
            [
                json!({"aspect":"references","reason":"not_requested","note":NOTE}),
                json!({"aspect":"rules","reason":"not_requested","note":NOTE}),
            ]
        );
        let compact = session.explore(call("compact", more));
        success(&compact);
        assert_eq!(sections(&compact), ["declaration"], "{compact}");
        assert_eq!(
            compact["data"]["omitted"],
            json!([{"reason":"not_requested","aspects":["callers","callees","references","rules",
                "endpoints","source","metrics","structure"],"note":NOTE}])
        );
    }
    for detail in ["compact", "full"] {
        for more in [
            // 120 files, without the one in the folder below.
            json!({"paths":["lib/*.js"]}),
            json!({"aspects":ALL}),
        ] {
            let answer = session.explore(call(detail, more));
            success(&answer);
            assert_eq!(sections(&answer), ALL, "{answer}");
            assert!(noted(&answer).is_empty(), "{answer}");
        }
    }

    let checkout = Checkout::with_files(&files).await;
    let mut session = checkout.session();
    for (detail, aspects) in [
        ("full", json!({"aspect":"references"})),
        (
            "compact",
            json!({"aspects":["callers","callees","references","endpoints","source","metrics",
                "structure"]}),
        ),
    ] {
        let answer = session.explore(call(detail, json!({})));
        assert_eq!(sections(&answer), ["declaration"], "{answer}");
        assert_eq!(left_out(&answer), RULES_NOT_FOUND, "{answer}");
        let mut entry = aspects;
        entry["reason"] = json!("not_requested");
        entry["note"] = json!(NOTE);
        assert_eq!(noted(&answer), [entry], "{answer}");
    }
}

/// #2183: each row of a folder names its app and layer, so a large folder's default waits for
/// the architecture like a small one's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_large_folder_waits_for_the_architecture() {
    let names: Vec<_> = (0..121).map(|at| format!("lib/f{at:03}.js")).collect();
    let files: Vec<_> = names
        .iter()
        .map(|name| (name.as_str(), "export function f() {}\n"))
        .collect();
    let temp = tempfile::tempdir().unwrap();
    let (identity, topology) =
        crate::mcp_protocol::published_inactive_checkout(temp.path(), &files);
    let (checkout, _release) = Checkout::held(temp, identity, topology).await;
    let runtime = checkout
        .registry
        .lock()
        .await
        .runtime(&checkout.identity.root_key)
        .unwrap();
    let clock = std::sync::Arc::downgrade(&runtime);
    runtime.set_mcp_building_gate_for_tests(std::sync::Arc::new(move || {
        clock
            .upgrade()
            .unwrap()
            .advance_mcp_clock_for_tests(std::time::Duration::from_secs(60));
    }));
    let answer = checkout
        .session()
        .explore(json!({"schemaVersion":1,"target":"lib","kind":"directory"}));
    assert_eq!(answer["error"]["code"], "building", "{answer}");
}
