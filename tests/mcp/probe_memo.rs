#![cfg(feature = "test-support")]
//! #1820: the completeness probes read and lex a document version once, however many passes
//! and questions need it, and what the memo keeps never changes an answer.
use crate::{explore_catalog::Checkout, mcp_protocol::published_inactive_checkout};
use serde_json::{Value, json};
use trellis::mcp::catalog::ToolSet;

const KEYS: [&str; 4] = ["plain", "in_macro", "in_attribute", "included"];

/// Every answer that probes unmeasured source, for each function. An answer names no time.
fn answers(checkout: &Checkout) -> Vec<Value> {
    let mut session = checkout.session(ToolSet::Classic);
    let mut explorer = checkout.session(ToolSet::Default);
    let mut answers = Vec::new();
    for name in KEYS {
        let key = format!("src/lib.rs::{name}");
        let calls = json!({"schemaVersion":1,"lookupKey":key});
        answers.push(session.ask("trellis_incoming_calls", calls)["data"].clone());
        let graph = json!({"schemaVersion":1,"lookupKey":key,"direction":"callers","depth":1,
            "maxNodes":8,"maxCalls":100});
        answers.push(session.ask("trellis_call_graph", graph)["data"].clone());
        answers.push(
            explorer.explore(json!({"schemaVersion":1,"target":key,"aspects":["callers"]}))["data"]
                .clone(),
        );
    }
    answers
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_document_is_lexed_once_and_a_full_memo_changes_no_answer() {
    let mut files = vec![
        (
            "Cargo.toml".to_owned(),
            "[package]\nname = \"fx\"\nversion = \"0.1.0\"\nedition = \"2021\"\n".to_owned(),
        ),
        (
            "src/lib.rs".to_owned(),
            "pub mod a; pub mod b; pub mod c;\npub fn plain() {}\npub fn in_macro() {}\n\
             pub fn in_attribute() {}\npub fn included() {}\n"
                .to_owned(),
        ),
        (
            "src/a.rs".to_owned(),
            "pub fn f() { other!(in_macro()); crate::plain(); }\n".to_owned(),
        ),
        (
            "src/b.rs".to_owned(),
            "#[serde(default = \"in_attribute\")]\npub struct Row;\n".to_owned(),
        ),
        (
            "src/c.rs".to_owned(),
            "include!(\"piece.rs\");\npub fn g() { println!(\"{}\", 1); }\n".to_owned(),
        ),
        (
            "src/piece.rs".to_owned(),
            "pub fn h() { other!(included()); }\n".to_owned(),
        ),
    ];
    // Documents with the same text share a fact.
    for n in 0..6 {
        files.push((
            format!("src/same{n}.rs"),
            "pub fn s() { println!(\"x\"); }\n".to_owned(),
        ));
    }
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    let checkout = Checkout::with_files(&files).await;
    let runtime = checkout.runtime().await;
    let reads = || runtime.probe_memo_for_tests().unwrap().0;

    // Six distinct Rust texts, two facts each at most.
    runtime.limit_probe_memo_for_tests(1 << 20).unwrap();
    let before = reads();
    let first = answers(&checkout);
    let lexed = reads() - before;
    assert!((6..=12).contains(&lexed), "{lexed}");
    assert!(
        first
            .iter()
            .any(|answer| answer.to_string().contains("gapCandidates")),
        "{first:?}"
    );
    // The same questions again lex nothing.
    let before = reads();
    assert_eq!(answers(&checkout), first);
    assert_eq!(reads(), before);
    assert!(runtime.probe_memo_for_tests().unwrap().1 <= 1 << 20);

    // Too small for any fact, or for all of them: one question still lexes each text once,
    // and every answer is the same.
    for limit in [0, 1500] {
        runtime.limit_probe_memo_for_tests(limit).unwrap();
        let mut session = checkout.session(ToolSet::Classic);
        let before = reads();
        session.ask(
            "trellis_incoming_calls",
            json!({"schemaVersion":1,"lookupKey":"src/lib.rs::in_macro"}),
        );
        assert!((1..=12).contains(&(reads() - before)), "{limit}");
        assert_eq!(answers(&checkout), first, "{limit}");
        assert!(runtime.probe_memo_for_tests().unwrap().1 <= limit);
    }
}

/// Known facts never hide damaged source. The damaged document is measured whole and only
/// holds the word `include` in a string, so no probe but the revision-wide search for renames
/// reads it. Each surface gets its own checkout, because a failed read schedules a re-index.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shortened_source_fails_with_a_warm_memo() {
    for explore in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let (identity, topology) = published_inactive_checkout(
            temp.path(),
            &[
                (
                    "Cargo.toml",
                    "[package]\nname = \"fx\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
                ),
                ("src/lib.rs", "pub mod word;\npub fn target() {}\n"),
                (
                    "src/word.rs",
                    "pub fn word() -> &'static str { \"include\" }\n",
                ),
            ],
        );
        let index = topology.index_db(&identity);
        let checkout = Checkout::published(temp, identity, topology).await;
        let runtime = checkout.runtime().await;
        let mut session = checkout.session(if explore {
            ToolSet::Default
        } else {
            ToolSet::Classic
        });
        let mut ask = || {
            if explore {
                session.explore(
                    json!({"schemaVersion":1,"target":"src/lib.rs::target","aspects":["callers"]}),
                )
            } else {
                session.ask(
                    "trellis_incoming_calls",
                    json!({"schemaVersion":1,"lookupKey":"src/lib.rs::target"}),
                )
            }
        };
        let warmed = ask();
        assert!(warmed["error"].is_null(), "{warmed}");
        assert!(
            warmed.to_string().contains("\"status\":\"complete\""),
            "{warmed}"
        );
        let reads = runtime.probe_memo_for_tests().unwrap().0;
        assert!(reads > 0);
        let db = rusqlite::Connection::open(&index).unwrap();
        db.busy_timeout(trellis::testing::HANG_BACKSTOP).unwrap();
        db.pragma_update(None, "ignore_check_constraints", true)
            .unwrap();
        let shortened = db
            .execute(
                "UPDATE document_versions
                 SET source_bytes=substr(source_bytes,1,length(source_bytes)-1)
                 WHERE path='src/word.rs'",
                [],
            )
            .unwrap();
        assert_eq!(shortened, 1);
        drop(db);
        let damaged = ask();
        assert_eq!(
            damaged["error"]["code"], "store_unavailable",
            "{explore} {damaged}"
        );
        assert_eq!(runtime.probe_memo_for_tests().unwrap().0, reads);
    }
}
