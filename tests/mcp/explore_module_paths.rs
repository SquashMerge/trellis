#![cfg(feature = "test-support")]
//! #1671: Rust module paths resolve through the proved module tree, failure text carries
//! the lookup candidates, and compact caller rows name a key Explore accepts.
use crate::explore_catalog::{Checkout, rows, section, success};
use serde_json::{Value, json};
use trellis::mcp::catalog::ToolSet;

fn module_files() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            "Cargo.toml",
            "[package]\nname = \"srv\"\nversion = \"0.1.0\"\n",
        ),
        (
            "src/lib.rs",
            "mod outside;\nmod nested;\npub fn target() {}\npub fn dup() {}\n\
             mod inline { pub fn within() {} }\n",
        ),
        (
            "src/outside.rs",
            "pub fn outside() { crate::target(); }\nmod inner { pub fn deep() {} }\n",
        ),
        ("src/nested/mod.rs", "pub mod leaf;\n"),
        ("src/nested/leaf.rs", "pub fn leafy() {}\n"),
        ("src/main.rs", "fn main() {}\nfn dup() {}\n"),
        // No `mod` declares it, so no proved module chain reaches it.
        ("src/stray.rs", "pub fn stray() {}\n"),
    ]
}

fn lookup_keys(answer: &Value) -> Vec<&str> {
    answer["data"]["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|candidate| candidate["lookupKey"].as_str().unwrap())
        .collect()
}

/// `a::b::f` and `crate::a::b::f` name the stable key their proved module spells, through
/// `foo.rs`, `foo/mod.rs` and inline modules, with or without an explicit symbol kind.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_module_path_resolves_through_the_proved_module_tree() {
    let checkout = Checkout::with_files(&module_files()).await;
    let mut session = checkout.session(ToolSet::Explore);
    for (target, key) in [
        ("outside::outside", "src/outside.rs::outside"),
        ("crate::outside::outside", "src/outside.rs::outside"),
        ("outside::inner::deep", "src/outside.rs::inner::deep"),
        ("nested::leaf::leafy", "src/nested/leaf.rs::leafy"),
        ("crate::nested::leaf::leafy", "src/nested/leaf.rs::leafy"),
        ("inline::within", "src/lib.rs::inline::within"),
        ("crate::target", "src/lib.rs::target"),
    ] {
        for kind in [None, Some("symbol")] {
            let mut arguments =
                json!({"schemaVersion":1,"target":target,"aspects":["declaration"]});
            if let Some(kind) = kind {
                arguments["kind"] = json!(kind);
            }
            let answer = session.explore(arguments);
            success(&answer);
            assert_eq!(
                answer["data"]["resolved"]["lookupKey"], key,
                "{target}: {answer}"
            );
            assert_eq!(answer["data"]["candidates"], json!([]));
        }
    }
}

/// Every crate whose module tree matches contributes, so a path that two crates both spell
/// is ambiguous: candidates only, as for any other literal.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_module_path_in_two_crates_returns_candidates() {
    let checkout = Checkout::with_files(&module_files()).await;
    let mut session = checkout.session(ToolSet::Explore);
    let answer = session.explore(json!({"schemaVersion":1,"target":"crate::dup"}));
    success(&answer);
    assert!(answer["data"]["resolved"].is_null(), "{answer}");
    assert_eq!(answer["data"]["sections"], json!([]));
    assert_eq!(
        lookup_keys(&answer),
        ["src/lib.rs::dup", "src/main.rs::dup"]
    );
}

/// A module path still matches exactly. A miss, including a file no proved chain reaches
/// or a misspelled leaf, fails `not_found` with candidates, and its text carries them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_module_path_miss_fails_with_candidates_in_its_text() {
    let checkout = Checkout::with_files(&module_files()).await;
    let mut session = checkout.session(ToolSet::Explore);
    for (target, leaf) in [
        ("stray::stray", "src/stray.rs::stray"),
        ("crate::outside::outsid", "src/outside.rs::outside"),
        ("nested::leafy", "src/nested/leaf.rs::leafy"),
    ] {
        let reply = session.request(
            "tools/call",
            json!({"name":"trellis_explore","arguments":{"schemaVersion":1,"target":target}}),
        );
        let result = &reply["result"];
        assert_eq!(result["isError"], true, "{reply}");
        let failure = &result["structuredContent"];
        assert_eq!(failure["error"]["code"], "not_found", "{reply}");
        let candidates = failure["error"]["candidates"].as_array().unwrap();
        let mut keys = Vec::new();
        for candidate in candidates {
            let resolved = session.explore(json!({"schemaVersion":1,
                "kind":candidate["kind"],"target":candidate["target"],"aspects":["declaration"]}));
            success(&resolved);
            keys.push(resolved["data"]["resolved"]["lookupKey"].clone());
        }
        assert!(keys.contains(&json!(leaf)), "{target}: {keys:?}");
        let text = result["content"][0]["text"].as_str().unwrap();
        assert!(text.len() <= 512);
        assert!(
            text.contains(&candidates[0].to_string()),
            "{target}: {text}"
        );
    }
    // Relative paths name no module the literal reaches.
    for target in ["self::target", "super::target", "crate::crate::target"] {
        let answer = session.explore(json!({"schemaVersion":1,"target":target}));
        assert_eq!(answer["error"]["code"], "not_found", "{target}: {answer}");
    }
}

/// A module path reaches an item only through modules. A function-local item, or one under
/// an impl, shares a lexical stable key with that spelling but no path reaches it: rustc
/// rejects `crate::outer::local` (E0433) and reads `crate::shared::item` as the module's
/// item only. Their file-qualified stable keys still resolve.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_module_path_reaches_items_only_through_modules() {
    let checkout = Checkout::with_files(&[
        (
            "Cargo.toml",
            "[package]\nname = \"srv\"\nversion = \"0.1.0\"\n",
        ),
        (
            "src/lib.rs",
            "mod shared { pub fn item() {} }\nfn shared() { fn item() {} item(); }\n\
             fn outer() { fn local() {} local(); }\npub struct S;\nimpl S { pub fn measure() {} }\n",
        ),
    ])
    .await;
    let mut session = checkout.session(ToolSet::Explore);
    for target in ["crate::outer::local", "outer::local", "crate::S::measure"] {
        let answer = session.explore(json!({"schemaVersion":1,"target":target}));
        assert_eq!(answer["error"]["code"], "not_found", "{target}: {answer}");
        assert_ne!(
            answer["error"]["candidates"],
            json!([]),
            "{target}: {answer}"
        );
    }
    for target in ["crate::shared::item", "shared::item"] {
        let answer =
            session.explore(json!({"schemaVersion":1,"target":target,"aspects":["declaration"]}));
        success(&answer);
        assert_eq!(
            answer["data"]["resolved"]["lookupKey"], "src/lib.rs::shared::item",
            "{target}: {answer}"
        );
        let declaration = &rows(section(&answer, "declaration"), "declaration")[0];
        assert_eq!(declaration["value"]["lines"]["start"], 1, "{answer}");
    }
    for key in ["src/lib.rs::outer::local", "src/lib.rs::S::measure"] {
        let answer = session.explore(json!({"schemaVersion":1,"target":key}));
        success(&answer);
        assert_eq!(answer["data"]["resolved"]["lookupKey"], key, "{answer}");
    }
    // The literal stable key is lexical: it names both `item`s.
    let both = session.explore(json!({"schemaVersion":1,"target":"src/lib.rs::shared::item"}));
    success(&both);
    assert_eq!(lookup_keys(&both).len(), 2, "{both}");
}

/// Each compact caller row carries `callerLookupKey`: its caller's stable key, or the syntax
/// ID when it has none. Passed back to Explore, it resolves that very caller.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_caller_rows_carry_keys_that_round_trip() {
    let checkout = Checkout::new().await;
    let mut session = checkout.session(ToolSet::Explore);
    let answer = session.explore(
        json!({"schemaVersion":1,"target":"src/lib.rs::target","aspects":["callers"],"limit":50}),
    );
    let callers = rows(section(&answer, "callers"), "incoming_call");
    let mut keys: Vec<&str> = callers
        .iter()
        .map(|row| row["callerLookupKey"].as_str().unwrap())
        .collect();
    keys.sort_unstable();
    keys.dedup();
    assert_eq!(
        keys,
        [
            "src/lib.rs::caller",
            "src/lib.rs::test_caller",
            "src/outside.rs::outside",
            "tests/it.rs::integration_caller",
        ]
    );
    // Compact rows carry no owner syntax ID (#1672); the full rows, in the same order, do.
    let full = session.explore(json!({"schemaVersion":1,"target":"src/lib.rs::target",
        "aspects":["callers"],"limit":50,"detail":"full"}));
    let detailed = rows(section(&full, "callers"), "incoming_call");
    assert_eq!(detailed.len(), callers.len());
    for (row, detailed) in callers.iter().zip(&detailed) {
        assert!(row.get("ownerSyntaxId").is_none(), "{row}");
        let resolved = session.explore(json!({"schemaVersion":1,
            "target":row["callerLookupKey"],"aspects":["declaration"],"detail":"full"}));
        success(&resolved);
        assert_eq!(
            resolved["data"]["resolved"]["identity"]["syntaxId"], detailed["ownerSyntaxId"],
            "{row}"
        );
    }
    // Paging keys each page's own callers.
    let page = session.explore(json!({"schemaVersion":1,"target":"src/lib.rs::target",
        "aspects":["callers"],"limit":1,"offset":3}));
    let paged = rows(section(&page, "callers"), "incoming_call");
    assert_eq!(paged.len(), 1);
    assert_eq!(paged[0]["callerLookupKey"], callers[3]["callerLookupKey"]);
    // The key replaces the display key in compact rows; full detail keeps the inherited
    // incoming-call row.
    for row in &callers {
        assert!(row.get("callerDisplayKey").is_none(), "{row}");
    }
    for row in detailed {
        assert!(row.get("callerLookupKey").is_none(), "{row}");
        assert!(row["callerDisplayKey"].is_string(), "{row}");
    }
}
