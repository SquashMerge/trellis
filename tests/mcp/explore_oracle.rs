#![cfg(feature = "test-support")]
//! The benchmark's tool-truth checks (`run.py oracle`) read the same facts from one explore
//! call as from the existing tools, for its callers, impact, rules and endpoints questions.
use crate::explore_catalog::{Checkout, expanded_rows, rows, section, success};
use serde_json::{Value, json};
use trellis::mcp::catalog::ToolSet;

/// Each caller's `(path, line, bindingMatch)`, the callers and impact checks' facts. A compact
/// row names its own path and line (#1672, and #1700 for `trellis_incoming_calls`); a full
/// incoming-calls row points into its `documents` table.
fn callers(rows: &[Value], documents: Option<&Value>) -> Vec<(Value, Value, Value)> {
    let mut found: Vec<_> = rows
        .iter()
        .map(|row| match documents {
            Some(documents) => (
                documents[row["doc"].as_u64().unwrap() as usize]["document"]["path"].clone(),
                row["lines"]["start"].clone(),
                row["bindingMatch"].clone(),
            ),
            None => (
                row["path"].clone(),
                row["line"].clone(),
                row["bindingMatch"].clone(),
            ),
        })
        .collect();
    found.sort_by_key(|fact| format!("{fact:?}"));
    found
}

async fn caller_check(target: &str) {
    let checkout = Checkout::new().await;
    let answer = checkout
        .session(ToolSet::Default)
        .explore(json!({"schemaVersion":1,"target":target,"aspects":["callers"],"limit":50}));
    success(&answer);
    let direct = checkout.session(ToolSet::Classic).ask(
        "trellis_incoming_calls",
        json!({"schemaVersion":1,"lookupKey":target,"limit":50,"compact":true}),
    );
    let expected = callers(direct["data"]["callers"].as_array().unwrap(), None);
    assert!(!expected.is_empty());
    // A caller's key starts with its path, so its row leaves the path out (#1852).
    let explored: Vec<Value> = expanded_rows(section(&answer, "callers"))
        .into_iter()
        .map(|mut row| {
            let mut row = row["row"].take();
            if row.get("path").is_none() {
                let key = row["callerLookupKey"].as_str().unwrap();
                row["path"] = json!(key.split_once("::").unwrap().0);
            }
            row
        })
        .collect();
    assert_eq!(callers(&explored, None), expected);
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
        .session(ToolSet::Default)
        .explore(json!({"schemaVersion":1,"target":"src/lib.rs","aspects":["rules"]}));
    success(&answer);
    let direct = checkout.session(ToolSet::Classic).ask(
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
    let rules = section(&answer, "rules");
    let mut governance = rows(rules, "governance");
    assert_eq!(governance.len(), 1);
    // The page holds each distinct verdict list once (#1852).
    let verdicts = &rules["meta"]["rules"]["governance"]["verdicts"];
    let index = governance[0]["paths"][0]["references"].as_u64().unwrap();
    let mut references = verdicts[index as usize].clone();
    for reference in references.as_array_mut().unwrap() {
        if reference.get("layers").is_none() {
            reference["layers"] = json!([]);
        }
    }
    governance[0]["paths"][0]["references"] = references;
    assert_eq!(collect(&governance[0]), collect(&direct["data"]));
    assert!(!collect(&direct["data"]).is_empty());
}

/// `trellis_endpoints` `data.endpoints[handler.path=…]` as `{method} {pathTemplate}`, from a
/// file's endpoints.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_oracle_endpoints() {
    let checkout = Checkout::new().await;
    let answer = checkout
        .session(ToolSet::Default)
        .explore(json!({"schemaVersion":1,"target":"src/main.rs","aspects":["endpoints"]}));
    success(&answer);
    let direct = checkout
        .session(ToolSet::Classic)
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
