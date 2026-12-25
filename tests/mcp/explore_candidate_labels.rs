#![cfg(feature = "test-support")]
//! #1702: a lookup miss's symbol candidates carry their stable keys as labels, in both
//! `structuredContent` and the failure text; a file-qualified key missing only its type
//! offers that member first; and the classic lookup-key tools carry the same candidates.
use crate::explore_catalog::{Checkout, success};
use serde_json::{Value, json};
use trellis::mcp::catalog::ToolSet;

fn files() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            "Cargo.toml",
            "[package]\nname = \"srv\"\nversion = \"0.1.0\"\n",
        ),
        (
            "src/lib.rs",
            "mod store;\nmod rejoin;\nmod two;\npub use rejoin::DestinationMutations;\n",
        ),
        (
            "src/store.rs",
            "pub struct Store;\nimpl Store {\n    pub fn open_for_tests() {}\n}\n",
        ),
        ("src/rejoin.rs", "pub struct DestinationMutations;\n"),
        (
            "src/two.rs",
            "pub struct A;\nimpl A { pub fn dup() {} }\npub struct B;\nimpl B { pub fn dup() {} }\n",
        ),
    ]
}

/// The failure's structured envelope and its text summary.
fn miss(
    session: &mut crate::explore_catalog::Session,
    name: &str,
    arguments: Value,
) -> (Value, String) {
    let reply = session.request("tools/call", json!({"name":name,"arguments":arguments}));
    let result = &reply["result"];
    assert_eq!(result["isError"], true, "{reply}");
    let failure = result["structuredContent"].clone();
    assert_eq!(failure["error"]["code"], "not_found", "{reply}");
    let text = result["content"][0]["text"].as_str().unwrap().to_owned();
    assert!(text.len() <= 512, "{} bytes: {text}", text.len());
    (failure, text)
}

/// An Explore miss's ranked candidates. #1783: without a kind, a valid path is also the last
/// candidate, as a file.
fn ranked<'a>(failure: &'a Value, target: &str) -> &'a [Value] {
    let candidates = failure["error"]["candidates"].as_array().unwrap();
    let (last, ranked) = candidates.split_last().unwrap();
    assert_eq!(last, &json!({"kind":"file","target":target}), "{failure}");
    ranked
}

fn labels(failure: &Value) -> Vec<&str> {
    failure["error"]["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|candidate| candidate["kind"] != "file")
        .map(|candidate| candidate["label"].as_str().unwrap())
        .collect()
}

/// A symbol candidate's label is the stable key its syntax ID resolves to, and the text
/// carries the whole labelled object.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_miss_candidates_carry_stable_key_labels() {
    let checkout = Checkout::with_files(&files()).await;
    let mut session = checkout.session(ToolSet::Default);
    let (failure, text) = miss(
        &mut session,
        "trellis_explore",
        json!({"schemaVersion":1,"target":"DestinationMutatoins"}),
    );
    let candidates = ranked(&failure, "DestinationMutatoins");
    assert_eq!(candidates.len(), 1, "{failure}");
    let candidate = &candidates[0];
    assert_eq!(candidate["kind"], "symbol");
    assert_eq!(candidate["label"], "src/rejoin.rs::DestinationMutations");
    assert!(text.contains(&candidate.to_string()), "{text}");
    assert!(
        text.contains("src/rejoin.rs::DestinationMutations"),
        "{text}"
    );
    // The label names the same declaration as the target.
    for target in [&candidate["target"], &candidate["label"]] {
        let answer = session.explore(json!({"schemaVersion":1,"target":target,
            "aspects":["declaration"],"detail":"full"}));
        success(&answer);
        assert_eq!(
            answer["data"]["resolved"]["identity"]["syntaxId"],
            candidate["target"]
        );
    }
    // File candidates are already readable and carry no label.
    let (failure, _) = miss(
        &mut session,
        "trellis_explore",
        json!({"schemaVersion":1,"target":"src/rejoin.r"}),
    );
    assert_eq!(
        failure["error"]["candidates"][0],
        json!({"kind":"file","target":"src/rejoin.rs"})
    );
}

/// `src/store.rs::open_for_tests` misses only the impl type: the one method of that name in
/// that file comes first with its full key. With two such methods there is no such
/// candidate, only the ranked suggestions, each labelled.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_miss_offers_the_one_type_member_first() {
    let checkout = Checkout::with_files(&files()).await;
    let mut session = checkout.session(ToolSet::Default);
    let (failure, text) = miss(
        &mut session,
        "trellis_explore",
        json!({"schemaVersion":1,"target":"src/store.rs::open_for_tests"}),
    );
    assert_eq!(
        labels(&failure)[0],
        "src/store.rs::Store::open_for_tests",
        "{failure}"
    );
    let first = &failure["error"]["candidates"][0];
    assert!(text.contains(&first.to_string()), "{text}");
    let targets: Vec<_> = failure["error"]["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|candidate| &candidate["target"])
        .collect();
    let unique: std::collections::BTreeSet<_> = targets.iter().map(|t| t.to_string()).collect();
    assert_eq!(unique.len(), targets.len(), "deduplicated: {failure}");
    let resolved = session.explore(json!({"schemaVersion":1,"target":first["label"],
        "aspects":["declaration"],"detail":"full"}));
    success(&resolved);
    assert_eq!(
        resolved["data"]["resolved"]["identity"]["syntaxId"],
        first["target"]
    );

    let (failure, _) = miss(
        &mut session,
        "trellis_explore",
        json!({"schemaVersion":1,"target":"src/two.rs::dup"}),
    );
    let mut found = labels(&failure);
    found.sort_unstable();
    assert_eq!(
        found,
        ["src/two.rs::A::dup", "src/two.rs::B::dup"],
        "{failure}"
    );
}

/// The single-candidate module-path miss of the 2026-12-14 benchmark: a module path that
/// names an item only through a `pub use` re-export that #1712 does not follow (a package
/// name as the first segment). Its one candidate is labelled with the defining file's key,
/// which resolves. The same re-export through `crate::` is followed (#1712) and resolves.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_reexported_module_path_miss_labels_the_defining_key() {
    let checkout = Checkout::with_files(&files()).await;
    let mut session = checkout.session(ToolSet::Default);
    let followed = session.explore(json!({"schemaVersion":1,
        "target":"crate::DestinationMutations","aspects":["declaration"]}));
    success(&followed);
    assert_eq!(
        followed["data"]["resolved"]["lookupKey"], "src/rejoin.rs::DestinationMutations",
        "{followed}"
    );
    let (failure, text) = miss(
        &mut session,
        "trellis_explore",
        json!({"schemaVersion":1,"target":"srv::DestinationMutations"}),
    );
    assert_eq!(
        labels(&failure),
        ["src/rejoin.rs::DestinationMutations"],
        "{failure}"
    );
    assert!(
        text.contains("src/rejoin.rs::DestinationMutations"),
        "{text}"
    );
    let answer = session.explore(json!({"schemaVersion":1,
        "target":"src/rejoin.rs::DestinationMutations","aspects":["declaration"]}));
    success(&answer);
}

/// The classic lookup-key tools fail a miss with the same labelled candidates, in
/// `structuredContent` and the text; a miss with none keeps the bare failure.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn classic_lookup_key_miss_carries_labelled_candidates() {
    let checkout = Checkout::with_files(&files()).await;
    let mut session = checkout.session(ToolSet::Classic);
    let mut expected = None;
    for name in [
        "trellis_declaration",
        "trellis_outgoing_calls",
        "trellis_incoming_calls",
        "trellis_call_graph",
    ] {
        let (failure, text) = miss(
            &mut session,
            name,
            json!({"schemaVersion":1,"lookupKey":"src/store.rs::open_for_tests"}),
        );
        let candidates = failure["error"]["candidates"].clone();
        let first = &candidates[0];
        assert_eq!(first["kind"], "symbol", "{name}: {failure}");
        assert_eq!(
            first["label"], "src/store.rs::Store::open_for_tests",
            "{name}: {failure}"
        );
        assert!(
            text.starts_with(&format!("{name} failed: not_found: Not found; candidates")),
            "{text}"
        );
        assert!(text.contains(&first.to_string()), "{name}: {text}");
        assert_eq!(*expected.get_or_insert(candidates.clone()), candidates);
    }
    let declaration = session.ask(
        "trellis_declaration",
        json!({"schemaVersion":1,"symbolId":expected.unwrap()[0]["target"]}),
    );
    assert!(declaration.get("error").is_none(), "{declaration}");

    let (failure, text) = miss(
        &mut session,
        "trellis_declaration",
        json!({"schemaVersion":1,"lookupKey":"src/store.rs::zz"}),
    );
    assert!(failure["error"].get("candidates").is_none(), "{failure}");
    assert_eq!(text, "trellis_declaration failed: not_found: Not found");
}

/// The type-member lookup is exact, so it runs at any admissible length; only #1639's
/// similarity ranking stops at its 256-byte cutoff. A key over the cutoff still gets its one
/// member, and one with no such member gets no fuzzy candidates, even where a shorter
/// literal with the same leaf would.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn type_member_lookup_runs_past_the_fuzzy_cutoff() {
    let path = format!("src/{}/{}/long.rs", "a".repeat(120), "b".repeat(120));
    let mut files: Vec<(&str, &str)> = files();
    files.push((
        &path,
        "pub struct Long;\nimpl Long { pub fn open_long() {} }\n",
    ));
    let checkout = Checkout::with_files(&files).await;
    let mut explore = checkout.session(ToolSet::Default);
    let mut all = checkout.session(ToolSet::Classic);

    let key = format!("{path}::open_long");
    assert!(key.len() > 256, "{}", key.len());
    let (failure, text) = miss(
        &mut explore,
        "trellis_explore",
        json!({"schemaVersion":1,"target":key}),
    );
    let candidates = ranked(&failure, &key);
    assert_eq!(candidates.len(), 1, "{failure}");
    assert_eq!(
        candidates[0]["label"],
        format!("{path}::Long::open_long"),
        "{failure}"
    );
    assert!(text.contains(&candidates[0].to_string()), "{text}");
    let (classic, _) = miss(
        &mut all,
        "trellis_declaration",
        json!({"schemaVersion":1,"lookupKey":key}),
    );
    assert_eq!(
        classic["error"]["candidates"],
        json!(candidates),
        "{classic}"
    );

    // A typo of the same leaf, under the cutoff, is suggested; over it, nothing is.
    let (short, _) = miss(
        &mut explore,
        "trellis_explore",
        json!({"schemaVersion":1,"target":"open_lng"}),
    );
    assert_eq!(
        labels(&short),
        [format!("{path}::Long::open_long")],
        "{short}"
    );
    let typo = format!("{path}::open_lng");
    let (failure, text) = miss(
        &mut explore,
        "trellis_explore",
        json!({"schemaVersion":1,"target":typo}),
    );
    assert!(ranked(&failure, &typo).is_empty(), "{failure}");
    assert!(text.starts_with("trellis_explore failed: not_found: Not found; "));
}
