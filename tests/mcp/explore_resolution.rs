#![cfg(feature = "test-support")]
//! Literal resolution: one match resolves, several return candidates, none fails (#1584).
use crate::explore_catalog::{Checkout, success};
use serde_json::{Value, json};
use trellis::mcp::catalog::ToolSet;

fn kinds(answer: &Value) -> Vec<(String, String)> {
    answer["data"]["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|candidate| {
            (
                candidate["kind"].as_str().unwrap().to_owned(),
                candidate["lookupKey"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

fn no_sections(answer: &Value) {
    success(answer);
    assert!(answer["data"]["resolved"].is_null(), "{answer}");
    assert_eq!(answer["data"]["sections"], json!([]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_workspace_1775_resolution() {
    let checkout = Checkout::new().await;
    let mut session = checkout.session(ToolSet::Explore);
    let answer = session.explore(json!({"schemaVersion":1,"target":".","kind":"workspace"}));
    success(&answer);
    let resolved = &answer["data"]["resolved"];
    assert_eq!(resolved["kind"], "workspace");
    assert_eq!(resolved["path"], ".");
    assert_eq!(resolved["lookupKey"], ".");
    assert_eq!(
        resolved["identity"],
        json!({"workspace":{"label":checkout.identity.root.file_name().unwrap().to_str().unwrap()}})
    );
    assert_eq!(answer["data"]["sections"].as_array().unwrap().len(), 1);
    assert_eq!(answer["data"]["sections"][0]["aspect"], "declaration");
    let implicit = session.explore(json!({"schemaVersion":1,"target":"."}));
    success(&implicit);
    assert_eq!(implicit["data"]["resolved"]["kind"], "directory");
    for literal in ["src", "trellis_show", ".trellis/rules.toml"] {
        let miss = session.explore(json!({"schemaVersion":1,"target":literal,"kind":"workspace"}));
        assert_eq!(miss["error"]["code"], "not_found", "{miss}");
        assert_eq!(miss["error"]["attemptedKind"], "workspace");
        assert_eq!(
            miss["error"]["candidates"],
            json!([{"kind":"workspace","target":"."}])
        );
    }
}

/// A name shared by a directory, a layer and an app is ambiguous across kinds: candidates
/// in kind order, no precedence and no section. `kind` picks one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_resolution_cross_kind_ambiguity_returns_candidates() {
    let checkout = Checkout::new().await;
    let mut session = checkout.session(ToolSet::Explore);
    let answer = session.explore(json!({"schemaVersion":1,"target":"web"}));
    no_sections(&answer);
    assert_eq!(
        kinds(&answer),
        [
            ("directory".to_owned(), "web".to_owned()),
            ("layer".to_owned(), "web".to_owned()),
            ("app".to_owned(), "web/package.json".to_owned()),
        ]
    );
    assert_eq!(
        answer["data"]["page"],
        json!({"offset":0,"nextOffset":null,"total":3})
    );
    for (kind, aspect) in [
        ("directory", "declaration"),
        ("layer", "rules"),
        ("app", "rules"),
    ] {
        let answer = session.explore(json!({"schemaVersion":1,"target":"web","kind":kind}));
        success(&answer);
        assert_eq!(answer["data"]["resolved"]["kind"], kind, "{answer}");
        assert_eq!(answer["data"]["candidates"], json!([]));
        assert_eq!(answer["data"]["sections"][0]["aspect"], aspect);
    }
}

/// Two declarations with one name are ambiguous; a path-qualified key resolves either.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_resolution_same_name_symbols_return_candidates() {
    let mut files = crate::explore_catalog::files();
    files.push(("src/again.rs", "pub fn target() {}\n"));
    let checkout = Checkout::with_files(&files).await;
    let mut session = checkout.session(ToolSet::Explore);
    let answer = session.explore(json!({"schemaVersion":1,"target":"target"}));
    no_sections(&answer);
    assert_eq!(
        kinds(&answer),
        [
            ("symbol".to_owned(), "src/again.rs::target".to_owned()),
            ("symbol".to_owned(), "src/lib.rs::target".to_owned()),
        ]
    );
    // Candidates page on their own, and the total counts every one.
    let first = session.explore(json!({"schemaVersion":1,"target":"target","limit":1}));
    assert_eq!(
        first["data"]["page"],
        json!({"offset":0,"nextOffset":1,"total":2})
    );
    for key in ["src/again.rs::target", "src/lib.rs::target"] {
        let answer = session.explore(json!({"schemaVersion":1,"target":key}));
        success(&answer);
        assert_eq!(answer["data"]["resolved"]["lookupKey"], key);
    }
}

/// An unknown target, and a known one asked for as another kind, fail `not_found` with
/// no data; an invalid kind or aspect fails validation.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_resolution_unknown_and_wrong_kind_fail_typed() {
    let checkout = Checkout::new().await;
    let mut session = checkout.session(ToolSet::Explore);
    let exact_symbol =
        session.explore(json!({"schemaVersion":1,"target":"target","kind":"symbol"}));
    success(&exact_symbol);
    let syntax_id = &exact_symbol["data"]["resolved"]["identity"]["syntaxId"];
    assert!(syntax_id.is_string());
    for (arguments, expected) in [
        (
            json!({"schemaVersion":1,"target":"no_such_thing"}),
            // #1783: a valid path may be a file about to be written.
            json!([{"kind":"file","target":"no_such_thing"}]),
        ),
        (
            json!({"schemaVersion":1,"target":"target","kind":"layer"}),
            json!([{"kind":"symbol","target":syntax_id,"label":"src/lib.rs::target"}]),
        ),
        // A wrong-kind miss still returns ranked suggestions: the exact file
        // ranks first, but does not suppress other files within the edit window.
        (
            json!({"schemaVersion":1,"target":"src/lib.rs","kind":"symbol"}),
            json!([
                {"kind":"file","target":"src/lib.rs"},
                {"kind":"file","target":"src/main.rs"}
            ]),
        ),
        (
            json!({"schemaVersion":1,"target":"server","kind":"app"}),
            json!([{"kind":"layer","target":"server"}]),
        ),
        // Prose is not interpreted.
        (
            json!({"schemaVersion":1,"target":"who calls target?"}),
            json!([]),
        ),
    ] {
        let answer = session.explore(arguments.clone());
        assert_eq!(
            answer["error"]["code"], "not_found",
            "{arguments}: {answer}"
        );
        assert!(answer.get("data").is_none());
        assert_eq!(
            answer["error"]["acceptedKinds"],
            json!([
                "symbol",
                "file",
                "directory",
                "endpoint",
                "layer",
                "app",
                "rule",
                "workspace"
            ])
        );
        assert_eq!(answer["error"].get("attemptedKind"), arguments.get("kind"));
        assert_eq!(
            answer["error"]["candidates"], expected,
            "{arguments}: {answer}"
        );
    }
    for arguments in [
        json!({"schemaVersion":1,"target":"target","kind":"function"}),
        json!({"schemaVersion":1,"target":"target","aspects":["callers","callers"]}),
        json!({"schemaVersion":1,"target":"target","aspects":["summary"]}),
        json!({"schemaVersion":1,"target":""}),
        json!({"schemaVersion":1,"target":"target","question":"who calls it"}),
    ] {
        let answer = session.explore(arguments.clone());
        assert_eq!(
            answer["error"]["code"], "invalid_request",
            "{arguments}: {answer}"
        );
    }
    let tool = session.explore(json!({"schemaVersion":1,"target":"trellis_show"}));
    assert_eq!(tool["error"]["code"], "unsupported_target", "{tool}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_lookup_unsupported_targets_do_not_override_exact_resolution() {
    let rules = format!(
        "{}\n[roles.any]\nselect={{language=['rust']}}\n\
         [[rules]]\nid='no-calls'\nfor_each='any'\nforbid=[{{calls='any'}}]\n\
         [[rules]]\nid='caller'\nfor_each='any'\nforbid=[{{calls='any'}}]\n",
        crate::explore_catalog::RULES
    );
    let mut files: Vec<(&str, &str)> = crate::explore_catalog::files();
    files.last_mut().unwrap().1 = &rules;
    files.push(("src/tools.rs", "pub fn trellis_show() {}\n"));
    let checkout = Checkout::with_files(&files).await;
    let mut session = checkout.session(ToolSet::Explore);
    // #1705: a rule name resolves as a rule; the rules file and tool names name no tool.
    for target in [
        "$layers",
        "$external",
        "$non_production",
        "$unassigned",
        "$declarations",
        "no-calls",
    ] {
        let answer = session.explore(json!({"schemaVersion":1,"target":target}));
        success(&answer);
        assert_eq!(answer["data"]["resolved"]["kind"], "rule", "{answer}");
    }
    for target in [
        ".trellis/rules.toml",
        "./.trellis/rules.toml",
        "trellis_read_source",
        "trellis_explore",
    ] {
        let answer = session.explore(json!({"schemaVersion":1,"target":target}));
        assert_eq!(answer["error"]["code"], "unsupported_target", "{answer}");
        assert_eq!(answer["error"]["retryable"], false);
        assert!(answer.get("data").is_none());
        assert!(answer["error"].get("tool").is_none(), "{answer}");
    }
    for target in ["trellis_show", "caller"] {
        let answer = session.explore(json!({"schemaVersion":1,"target":target}));
        success(&answer);
        assert_eq!(answer["data"]["resolved"]["kind"], "symbol");
    }
    let answer = session.explore(json!({"schemaVersion":1,"target":"src/","kind":"directory"}));
    assert_eq!(answer["error"]["code"], "unsupported_target", "{answer}");
    let alternative = &answer["error"]["alternative"];
    assert_eq!(alternative, &json!({"kind":"directory","target":"src"}));
    let directory = session.explore(json!({"schemaVersion":1,
        "target":alternative["target"],"kind":alternative["kind"]}));
    success(&directory);
    assert_eq!(directory["data"]["resolved"]["lookupKey"], "src");

    // Only actual tool names are recognized. A nonexistent indexed directory is a miss.
    for target in ["trellis_show_typo", "src/not_indexed/"] {
        let answer = session.explore(json!({"schemaVersion":1,"target":target}));
        assert_eq!(answer["error"]["code"], "not_found", "{answer}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_lookup_suggestions_are_ranked_bounded_and_match_standalone_find() {
    let mut files = crate::explore_catalog::files();
    files.push((
        "src/near.rs",
        "pub fn targab() {}\npub fn targac() {}\npub fn targad() {}\n\
         pub fn targaf() {}\npub fn targag() {}\npub fn targah() {}\n",
    ));
    let checkout = Checkout::with_files(&files).await;
    let mut explore = checkout.session(ToolSet::Explore);
    let mut all = checkout.session(ToolSet::All);
    let found = all.ask(
        "trellis_find_symbols",
        json!({"schemaVersion":1,"query":"tar","compact":true}),
    );
    let by_id: std::collections::BTreeMap<_, _> = found["data"]["symbols"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| (row["symbolId"].as_str().unwrap(), row))
        .collect();
    assert_eq!(by_id.len(), 7);
    let miss = explore.explore(json!({"schemaVersion":1,"target":"targte","kind":"symbol",
        "paths":["web/**"],"limit":1}));
    assert_eq!(miss["error"]["code"], "not_found", "{miss}");
    assert_eq!(miss["error"]["currentBasis"], found["evidenceBasis"]);
    let candidates = miss["error"]["candidates"].as_array().unwrap();
    assert_eq!(candidates.len(), 5);

    let mut ranked_ids: Vec<_> = by_id.keys().copied().collect();
    ranked_ids.sort_by_key(|id| (by_id[id]["name"] != "target", *id));
    for (candidate, id) in candidates.iter().zip(ranked_ids) {
        assert_eq!(
            candidate,
            &json!({"kind":"symbol","target":id,"label":by_id[id]["stableLookupKey"]})
        );
        let answer = explore.explore(json!({"schemaVersion":1,
            "kind":candidate["kind"],"target":candidate["target"],"aspects":["declaration"]}));
        success(&answer);
        assert_eq!(answer["data"]["resolved"]["identity"]["syntaxId"], id);
        assert_eq!(
            answer["data"]["resolved"]["lookupKey"],
            by_id[id]["stableLookupKey"]
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_lookup_suggestion_work_guards() {
    let largest_query = "x".repeat(256);
    let oversized_name = "y".repeat(257);
    let source = format!(
        "pub fn {largest_query}() {{}}\npub fn {oversized_name}() {{}}\npub fn tap() {{}}\n"
    );
    let long_path = format!("src/{}/{}/file.rs", "a".repeat(128), "b".repeat(128));
    let checkout =
        Checkout::with_files(&[("src/lib.rs", &source), (&long_path, "pub fn leaf() {}")]).await;
    let mut session = checkout.session(ToolSet::Explore);
    // These names still resolve as exact selectors even at the similarity work bounds.
    for target in [&largest_query, &oversized_name] {
        let answer = session.explore(json!({"schemaVersion":1,"target":target,"kind":"symbol"}));
        success(&answer);
    }
    let oversized_query = format!("{largest_query}z");
    let large_candidate = &oversized_name[..256];
    let mut unexpected = Vec::new();
    for target in [
        oversized_query.as_str(),
        large_candidate,
        "tap\0",
        "ta",
        "fiel.rs",
    ] {
        let miss = session.explore(json!({"schemaVersion":1,"target":target,"kind":"symbol"}));
        assert_eq!(miss["error"]["code"], "not_found", "{miss}");
        if miss["error"]["candidates"] != json!([]) {
            unexpected.push(target);
        }
    }
    assert!(
        unexpected.is_empty(),
        "unexpected suggestions for {unexpected:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_lookup_file_and_layer_suggestions_are_exact_indexed_targets() {
    let checkout = Checkout::new().await;
    let mut explore = checkout.session(ToolSet::Explore);
    let mut all = checkout.session(ToolSet::All);
    let governance = all.ask(
        "trellis_rules_for",
        json!({"schemaVersion":1,"paths":["src/lib.rs"]}),
    );
    let path = &governance["data"]["paths"][0];
    assert_eq!(path["indexed"], true);
    for (typo, kind, exact) in [
        ("src/lbi.rs", "file", "src/lib.rs"),
        ("sevrer", "layer", "server"),
    ] {
        let miss = explore.explore(json!({"schemaVersion":1,"target":typo}));
        assert_eq!(miss["error"]["code"], "not_found", "{miss}");
        let candidate = &miss["error"]["candidates"][0];
        assert_eq!(candidate, &json!({"kind":kind,"target":exact}));
        let answer = explore.explore(json!({"schemaVersion":1,
            "kind":candidate["kind"],"target":candidate["target"]}));
        success(&answer);
        assert_eq!(answer["data"]["resolved"]["lookupKey"], exact);
        assert_eq!(miss["error"]["currentBasis"], governance["evidenceBasis"]);
        assert_eq!(
            &candidate["target"],
            if kind == "file" {
                &path["path"]
            } else {
                &path["layer"]["name"]
            }
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_lookup_suggests_a_file_after_the_first_500_documents() {
    let early: Vec<_> = (0..501).map(|at| format!("src/a{at:03}.rs")).collect();
    let mut files = crate::explore_catalog::files();
    files.extend(
        early
            .iter()
            .map(|path| (path.as_str(), "pub fn filler() {}\n")),
    );
    files.push(("src/zz_lookup.rs", "pub fn lookup() {}\n"));
    let checkout = Checkout::with_files(&files).await;
    let mut session = checkout.session(ToolSet::Explore);
    let miss = session.explore(json!({"schemaVersion":1,"target":"src/zz_lokup.rs"}));
    assert_eq!(miss["error"]["code"], "not_found", "{miss}");
    let expected = json!({"kind":"file","target":"src/zz_lookup.rs"});
    assert_eq!(miss["error"]["candidates"][0], expected, "{miss}");
    let exact =
        session.explore(json!({"schemaVersion":1,"kind":"file","target":expected["target"]}));
    success(&exact);
    assert_eq!(exact["data"]["resolved"]["lookupKey"], expected["target"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_lookup_probes_inside_the_second_half_of_symbol_names() {
    let mut files = crate::explore_catalog::files();
    let mut source = String::from("pub fn get_symbol() {}\n");
    for at in 0..40 {
        source.push_str(&format!("pub fn get_aaa_{at:02}() {{}}\n"));
    }
    files.push(("src/probe.rs", &source));
    let checkout = Checkout::with_files(&files).await;
    let mut session = checkout.session(ToolSet::Explore);
    let exact = session.explore(json!({"schemaVersion":1,"target":"get_symbol","kind":"symbol"}));
    success(&exact);
    let id = &exact["data"]["resolved"]["identity"]["syntaxId"];
    let miss = session.explore(json!({"schemaVersion":1,"target":"get_symbl","kind":"symbol"}));
    assert_eq!(miss["error"]["code"], "not_found", "{miss}");
    assert_eq!(
        miss["error"]["candidates"][0],
        json!({"kind":"symbol","target":id,"label":"src/probe.rs::get_symbol"}),
        "{miss}"
    );
}

/// Each kind resolves from its literal form, with the kind's default aspects.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_resolution_each_kind_resolves_with_its_defaults() {
    let checkout = Checkout::new().await;
    let mut session = checkout.session(ToolSet::Explore);
    for (target, kind, aspects) in [
        (
            "src/lib.rs::caller",
            "symbol",
            &["declaration", "callers", "callees"][..],
        ),
        (
            "src/lib.rs",
            "file",
            &["declaration", "references", "rules"][..],
        ),
        (
            "src",
            "directory",
            &["declaration", "references", "rules"][..],
        ),
        ("GET /health", "endpoint", &["endpoints"][..]),
        ("server", "layer", &["rules"][..]),
        ("srv", "app", &["rules"][..]),
        (".", "workspace", &["declaration"][..]),
    ] {
        let mut args = json!({"schemaVersion":1,"target":target});
        if kind == "workspace" {
            args["kind"] = json!(kind);
        }
        let answer = session.explore(args);
        success(&answer);
        assert_eq!(answer["data"]["resolved"]["kind"], kind, "{target}");
        let sections: Vec<_> = answer["data"]["sections"]
            .as_array()
            .unwrap()
            .iter()
            .map(|section| section["aspect"].as_str().unwrap())
            .collect();
        assert_eq!(sections, aspects, "{target}");
        let omitted: Vec<_> = answer["data"]["omitted"]
            .as_array()
            .unwrap()
            .iter()
            .map(|omission| omission["aspect"].as_str().unwrap())
            .collect();
        assert_eq!(sections.len() + omitted.len(), 9, "{target}");
        let expected: Vec<_> = [
            "declaration",
            "callers",
            "callees",
            "references",
            "rules",
            "endpoints",
            "source",
            "metrics",
            "structure",
        ]
        .into_iter()
        .filter(|aspect| !aspects.contains(aspect))
        .map(|aspect| json!({"aspect":aspect,"reason":"not_requested"}))
        .collect();
        assert_eq!(answer["data"]["omitted"], json!(expected));
    }
    // An aspect that does not apply to the kind is omitted as such, never empty.
    let answer =
        session.explore(json!({"schemaVersion":1,"target":"server","aspects":["callers","rules"]}));
    assert_eq!(
        answer["data"]["omitted"],
        json!([{"aspect":"declaration","reason":"not_requested"},
            {"aspect":"callers","reason":"not_applicable"},
            {"aspect":"callees","reason":"not_requested"},
            {"aspect":"references","reason":"not_requested"},
            {"aspect":"endpoints","reason":"not_requested"},
            {"aspect":"source","reason":"not_requested"},
            {"aspect":"metrics","reason":"not_requested"},
            {"aspect":"structure","reason":"not_requested"}])
    );
    for (target, kind) in [
        ("src/lib.rs::caller", "symbol"),
        ("GET /health", "endpoint"),
    ] {
        let answer = session.explore(json!({"schemaVersion":1,"target":target,"kind":kind,
            "aspects":["metrics"]}));
        success(&answer);
        assert_eq!(answer["data"]["sections"], json!([]));
        assert_eq!(
            answer["data"]["omitted"],
            json!([
                {"aspect":"declaration","reason":"not_requested"},
                {"aspect":"callers","reason":"not_requested"},
                {"aspect":"callees","reason":"not_requested"},
                {"aspect":"references","reason":"not_requested"},
                {"aspect":"rules","reason":"not_requested"},
                {"aspect":"endpoints","reason":"not_requested"},
                {"aspect":"source","reason":"not_requested"},
                {"aspect":"metrics","reason":"not_applicable"},
                {"aspect":"structure","reason":"not_requested"}
            ])
        );
    }
}
