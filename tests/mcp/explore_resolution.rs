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
    for arguments in [
        json!({"schemaVersion":1,"target":"no_such_thing"}),
        json!({"schemaVersion":1,"target":"target","kind":"file"}),
        json!({"schemaVersion":1,"target":"src/lib.rs","kind":"symbol"}),
        json!({"schemaVersion":1,"target":"server","kind":"app"}),
        // Prose is not interpreted.
        json!({"schemaVersion":1,"target":"who calls target?"}),
    ] {
        let answer = session.explore(arguments.clone());
        assert_eq!(
            answer["error"]["code"], "not_found",
            "{arguments}: {answer}"
        );
        assert!(answer.get("data").is_none());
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
    ] {
        let answer = session.explore(json!({"schemaVersion":1,"target":target}));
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
        assert_eq!(sections.len() + omitted.len(), 7, "{target}");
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
            {"aspect":"source","reason":"not_requested"}])
    );
}
