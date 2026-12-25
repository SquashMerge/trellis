#![cfg(feature = "test-support")]
//! #1376: `trellis_rules_for` through the daemon-socket MCP session, each answer validated
//! against its catalog schema.
use crate::mcp_protocol::{
    classic_session, modern, next_reply, published_inactive_checkout, tool,
    validate_structured_content,
};
use serde_json::{Value, json};
use std::{fs, io::Write};
use trellis::daemon::registry::CheckoutRegistry;

const RULES: &str = "version = 1\n[layers.high]\norder = 1\npaths = [\"src/high.rs\"]\n\
[layers.low]\norder = 2\npaths = [\"src/low*.rs\"]\n";

/// Existing and new paths get their layers, verdicts and roles at the admitted head; bad
/// paths, a missing rules file and an invalid one are typed failures.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rules_for_answers_existing_and_new_paths_and_typed_failures() {
    let temp = tempfile::tempdir().unwrap();
    let (identity, topology) = published_inactive_checkout(
        temp.path(),
        &[
            ("src/lib.rs", "mod high; mod low;\n"),
            ("src/high.rs", "pub fn target() {}\n"),
            ("src/low.rs", "pub fn run() { crate::high::target(); }\n"),
            ("tests/it.rs", "#[test]\nfn it() {}\n"),
            (".trellis/rules.toml", RULES),
        ],
    );
    let head = {
        let store = trellis::testing::retry_admission(|| {
            trellis::store::Store::open_for_tests(temp.path(), &identity.root)
        });
        store.index_baseline().unwrap()
    };
    let mut registry = CheckoutRegistry::with_roots(topology);
    registry.attach_launch(1376, &identity).unwrap();
    // Activated up front, so the first call does not spend its deadline activating.
    let _runtime = registry.activate(&identity.root_key).unwrap();
    let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
    let (mut client, mut reader, thread) = classic_session(&identity, &registry, 1376, None);
    let mut structured = Vec::new();
    let mut next = 0;
    let mut ask = |arguments: Value, code: Option<&str>| -> Value {
        next += 1;
        writeln!(
            client,
            "{}",
            modern(
                json!(next),
                "tools/call",
                json!({"name":"trellis_rules_for","arguments":arguments})
            )
        )
        .unwrap();
        let reply = next_reply(&mut reader);
        let envelope = reply["result"]["structuredContent"].clone();
        structured.push(json!({"name":"trellis_rules_for","structuredContent":envelope}));
        tool(&reply, code, true);
        envelope
    };
    let answer = ask(
        json!({"schemaVersion":1,"paths":["src/low.rs","src/low_new.rs","tests/it.rs","src/new.py"]}),
        None,
    );
    assert_eq!(answer["evidenceBasis"], serde_json::to_value(head).unwrap());
    assert_eq!(answer["partial"], false);
    assert_eq!(answer["warnings"], json!([]));
    let data = &answer["data"];
    assert_eq!(data["rulesForVersion"], "rules-for:v2");
    assert_eq!(data["rulesFile"]["path"], ".trellis/rules.toml");
    let paths = data["paths"].as_array().unwrap();
    let field = |key: &str| -> Vec<Value> { paths.iter().map(|row| row[key].clone()).collect() };
    assert_eq!(
        field("path"),
        ["src/low.rs", "src/low_new.rs", "tests/it.rs", "src/new.py"].map(|p| json!(p))
    );
    assert_eq!(
        field("indexed"),
        [true, false, true, false].map(|indexed| json!(indexed))
    );
    // Stored roles for indexed files; a new Rust file's role depends on its parent.
    assert_eq!(
        field("role"),
        ["production", "unknown", "test", "production"].map(|role| json!(role))
    );
    assert_eq!(paths[0]["layer"]["name"], "low");
    assert_eq!(paths[1]["layer"]["name"], "low");
    assert!(paths[2]["layer"].is_null());
    assert_eq!(paths[2]["unassigned"], "allow");
    assert_eq!(
        paths[0]["references"],
        json!([
            {"status":"conforms","key":"same_layer","layers":["low"]},
            {"status":"deviates","key":"order","layers":["high"]},
        ])
    );
    // The same question answers the same.
    assert_eq!(
        ask(
            json!({"schemaVersion":1,"paths":["src/low.rs","src/low_new.rs","tests/it.rs","src/new.py"]}),
            None
        )["data"],
        *data
    );
    // Bounds and validation: 1 to 20 distinct file paths, not globs.
    let many: Vec<String> = (0..21).map(|index| format!("src/f{index}.rs")).collect();
    for paths in [
        json!([]),
        json!(many),
        json!(["src/a.rs", "src/a.rs"]),
        json!(["src/*.rs"]),
        json!(["../outside.rs"]),
        json!(["/abs.rs"]),
        json!([1]),
        json!("src/a.rs"),
    ] {
        let failure = ask(
            json!({"schemaVersion":1,"paths":paths}),
            Some("invalid_request"),
        );
        assert!(
            failure["error"]["message"]
                .as_str()
                .unwrap()
                .starts_with("`paths` must be 1 to 20 distinct"),
            "{failure}"
        );
    }
    ask(json!({"schemaVersion":1}), Some("invalid_request"));
    ask(
        json!({"schemaVersion":1,"paths":["src/a.rs"],"expectedBasis":serde_json::to_value(head).unwrap()}),
        Some("invalid_request"),
    );
    // A rules file that does not parse is the located `invalid_rules`.
    let rules = identity.root.join(".trellis/rules.toml");
    fs::write(&rules, "version = 2\n").unwrap();
    let invalid = ask(
        json!({"schemaVersion":1,"paths":["src/low.rs"]}),
        Some("invalid_rules"),
    );
    assert_eq!(
        invalid["error"]["diagnostic"]["kind"], "schema",
        "{invalid}"
    );
    assert_eq!(
        invalid["error"]["diagnostic"]["path"],
        ".trellis/rules.toml"
    );
    // No rules file is `rules_not_found`.
    fs::remove_file(&rules).unwrap();
    let missing = ask(
        json!({"schemaVersion":1,"paths":["src/low.rs"]}),
        Some("rules_not_found"),
    );
    assert!(missing.get("data").is_none());
    validate_structured_content(&structured);
    drop(reader);
    drop(client);
    thread.join().unwrap().unwrap();
}
