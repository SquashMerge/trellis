#![cfg(feature = "test-support")]
//! The benchmark's tool-truth checks (`run.py oracle`) read the same facts from one explore
//! call as from the existing tools, for its callers, impact, rules and endpoints questions.
use crate::explore_catalog::{Checkout, rows, section, success};
use serde_json::{Value, json};
use trellis::mcp::catalog::ToolSet;

/// `data.callers[].{ownerSyntaxId,bindingMatch}`, the callers and impact checks' facts. Compact
/// Explore rows name a caller by `callerLookupKey` rather than its display key (#1671); the
/// caller's syntax ID is in both.
fn callers(rows: &[Value]) -> Vec<(Value, Value)> {
    let mut found: Vec<_> = rows
        .iter()
        .map(|row| (row["ownerSyntaxId"].clone(), row["bindingMatch"].clone()))
        .collect();
    found.sort_by_key(|pair| pair.0.to_string());
    found
}

async fn caller_check(target: &str) {
    let checkout = Checkout::new().await;
    let answer = checkout
        .session(ToolSet::Explore)
        .explore(json!({"schemaVersion":1,"target":target,"aspects":["callers"],"limit":50}));
    success(&answer);
    let direct = checkout.session(ToolSet::All).ask(
        "trellis_incoming_calls",
        json!({"schemaVersion":1,"lookupKey":target,"limit":50,"compact":true}),
    );
    let expected = callers(direct["data"]["callers"].as_array().unwrap());
    assert!(!expected.is_empty());
    assert_eq!(
        callers(&rows(section(&answer, "callers"), "incoming_call")),
        expected
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_oracle_callers() {
    caller_check("src/lib.rs::target").await;
}

/// Impact asks who is affected by a change: the same caller collection, here for a
/// function whose callers are only in production code.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_oracle_impact() {
    caller_check("web/util.js::util").await;
}

/// `trellis_rules_for` `data.paths[path].references[status].layers`, from a file's rules.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_oracle_rules() {
    let checkout = Checkout::new().await;
    let answer = checkout
        .session(ToolSet::Explore)
        .explore(json!({"schemaVersion":1,"target":"src/lib.rs","aspects":["rules"]}));
    success(&answer);
    let direct = checkout.session(ToolSet::All).ask(
        "trellis_rules_for",
        json!({"schemaVersion":1,"paths":["src/lib.rs"]}),
    );
    let collect = |data: &Value| -> Vec<(Value, Value)> {
        data["paths"][0]["references"]
            .as_array()
            .unwrap()
            .iter()
            .map(|reference| (reference["status"].clone(), reference["layers"].clone()))
            .collect()
    };
    let governance = rows(section(&answer, "rules"), "governance");
    assert_eq!(governance.len(), 1);
    assert_eq!(collect(&governance[0]), collect(&direct["data"]));
    assert!(!collect(&direct["data"]).is_empty());
}

/// `trellis_endpoints` `data.endpoints[handler.path=…]` as `{method} {pathTemplate}`, from a
/// file's endpoints.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_oracle_endpoints() {
    let checkout = Checkout::new().await;
    let answer = checkout
        .session(ToolSet::Explore)
        .explore(json!({"schemaVersion":1,"target":"src/main.rs","aspects":["endpoints"]}));
    success(&answer);
    let direct = checkout
        .session(ToolSet::All)
        .ask("trellis_endpoints", json!({"schemaVersion":1,"limit":50}));
    let collect = |endpoints: &[Value]| -> Vec<String> {
        endpoints
            .iter()
            .filter(|endpoint| endpoint["handler"]["path"] == "src/main.rs")
            .map(|endpoint| format!("{} {}", endpoint["method"], endpoint["pathTemplate"]))
            .collect()
    };
    let expected = collect(direct["data"]["endpoints"].as_array().unwrap());
    assert_eq!(expected, ["\"GET\" \"/health\""]);
    assert_eq!(
        collect(&rows(section(&answer, "endpoints"), "endpoint")),
        expected
    );
}
