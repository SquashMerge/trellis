#![cfg(feature = "test-support")]
//! The benchmark's tool-truth checks (`run.py oracle`) read these facts from one Explore call,
//! for its callers, impact, rules and endpoints questions.
use crate::explore_catalog::{Checkout, expanded_rows, rows, section, success};
use serde_json::{Value, json};
use trellis::mcp::catalog::ToolSet;

/// Each caller's `(path, line, bindingMatch)`, the callers and impact checks' facts.
async fn caller_check(target: &str, expected: &[(&str, u64)]) {
    let checkout = Checkout::new().await;
    let answer = checkout
        .session(ToolSet::Default)
        .explore(json!({"schemaVersion":1,"target":target,"aspects":["callers"],"limit":50}));
    success(&answer);
    let mut found: Vec<_> = expanded_rows(section(&answer, "callers"))
        .into_iter()
        .map(|row| {
            let row = &row["row"];
            // A caller's key starts with its path, so its row leaves the path out (#1852).
            let key = row["callerLookupKey"].as_str().unwrap();
            let path = row["path"]
                .as_str()
                .unwrap_or(key.split_once("::").unwrap().0);
            assert_eq!(row["bindingMatch"], "noTarget", "{row}");
            (path.to_owned(), row["line"].as_u64().unwrap())
        })
        .collect();
    found.sort();
    let expected: Vec<_> = expected
        .iter()
        .map(|(path, line)| ((*path).to_owned(), *line))
        .collect();
    assert_eq!(found, expected, "{answer}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_oracle_callers() {
    let expected = [
        ("src/lib.rs", 3),
        ("src/lib.rs", 3),
        ("src/lib.rs", 5),
        ("src/outside.rs", 1),
        ("tests/it.rs", 3),
    ];
    caller_check("src/lib.rs::target", &expected).await;
}

/// Impact asks who is affected by a change: the same caller collection, here for a
/// function whose callers are only in production code.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_oracle_impact() {
    caller_check("web/util.js::util", &[("web/app.js", 2)]).await;
}

/// `paths[path].references[status].layers`, from a file's rules.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_oracle_rules() {
    let checkout = Checkout::new().await;
    let answer = checkout
        .session(ToolSet::Default)
        .explore(json!({"schemaVersion":1,"target":"src/lib.rs","aspects":["rules"]}));
    success(&answer);
    let rules = section(&answer, "rules");
    let governance = rows(rules, "governance");
    assert_eq!(governance.len(), 1);
    // The page holds each distinct verdict list once (#1852).
    let verdicts = &rules["meta"]["rules"]["governance"]["verdicts"];
    let index = governance[0]["paths"][0]["references"].as_u64().unwrap();
    let layers = |status: &str| -> Vec<&Value> {
        verdicts[index as usize]
            .as_array()
            .unwrap()
            .iter()
            .filter(|reference| reference["status"] == status)
            .flat_map(|reference| reference["layers"].as_array().into_iter().flatten())
            .collect()
    };
    // `server` may use itself; what `web`, another app's layer, may be used for is unknown.
    assert_eq!(layers("conforms"), ["server"], "{answer}");
    assert_eq!(layers("unknown"), ["web"], "{answer}");
}

/// `endpoints[handler.path=…]` as `{method} {pathTemplate}`, from a file's endpoints.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_oracle_endpoints() {
    let checkout = Checkout::new().await;
    let answer = checkout
        .session(ToolSet::Default)
        .explore(json!({"schemaVersion":1,"target":"src/main.rs","aspects":["endpoints"]}));
    success(&answer);
    let endpoints = rows(section(&answer, "endpoints"), "endpoint");
    let found: Vec<_> = endpoints
        .iter()
        .filter(|endpoint| endpoint["handler"]["path"] == "src/main.rs")
        .map(|endpoint| format!("{} {}", endpoint["method"], endpoint["pathTemplate"]))
        .collect();
    assert_eq!(found, ["\"GET\" \"/health\""]);
}
