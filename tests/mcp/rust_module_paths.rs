#![cfg(feature = "test-support")]
//! #1817: a file that several Rust modules load has one module path in rust-analyzer's index,
//! so Trellis can't bind a call through another path. Every callers answer says so.
use crate::explore_rust_items::semantic_checkout;
use crate::semantic_batch_support::DocSpec;
use protobuf::Message;
use serde_json::json;
use std::path::Path;
use trellis::mcp::catalog::ToolSet;

/// The committed workspace's files, and rust-analyzer's documents for them.
fn fixture() -> (Vec<(String, String)>, Vec<DocSpec>) {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/scip-rust-analyzer-module-paths");
    let index = scip::types::Index::parse_from_bytes(
        &std::fs::read(fixture.join("documents.scip")).unwrap(),
    )
    .unwrap();
    let read = |path: &str| {
        let text = std::fs::read_to_string(fixture.join("workspace").join(path)).unwrap();
        (path.to_owned(), text)
    };
    let files = std::iter::once(read("Cargo.toml"))
        // rust-analyzer has no document for the file that `include!` reads.
        .chain([read("src/pulled.rs")])
        .chain(index.documents.iter().map(|d| read(&d.relative_path)))
        .collect();
    let documents = index
        .documents
        .iter()
        .map(|document| {
            let mut spec = DocSpec::new(&document.relative_path);
            for symbol in &document.symbols {
                spec = spec.symbol(&symbol.symbol, symbol.kind.value(), &[]);
            }
            for occurrence in &document.occurrences {
                spec = spec.occurrence(
                    &occurrence.range,
                    &[],
                    &occurrence.symbol,
                    occurrence.symbol_roles,
                );
            }
            spec
        })
        .collect();
    (files, documents)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn callers_through_another_module_path_are_listed_and_never_complete() {
    let (files, documents) = fixture();
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    let (checkout, _startup) = semantic_checkout(&files, documents).await;
    let mut session = checkout.session(ToolSet::Classic);
    let mut explore = checkout.session(ToolSet::Default);
    // The calls of each function, and those through a path rust-analyzer didn't define. The
    // `old` package's `same` is another function: its call stays external.
    for (key, bound, unbound, elsewhere) in [
        ("src/shared.rs::same", 1, 2, 1),
        ("src/deep/leaf.rs::tip", 2, 1, 0),
        ("src/deep/below.rs::root", 1, 1, 0),
        ("src/alt.rs::renamed", 1, 2, 0),
        ("src/pulled.rs::piece", 0, 1, 0),
    ] {
        let incoming = session.ask(
            "trellis_incoming_calls",
            json!({"schemaVersion":1,"lookupKey":key}),
        );
        assert_eq!(
            incoming["data"]["bindingMatches"],
            json!({"boundHere":bound,"pointsHere":0,"noTarget":unbound,"pointsElsewhere":elsewhere}),
            "{key}"
        );
        let graph = session.ask(
            "trellis_call_graph",
            json!({"schemaVersion":1,"lookupKey":key,"direction":"callers","depth":1}),
        );
        let explored = explore
            .explore(json!({"schemaVersion":1,"target":key,"kind":"symbol","aspects":["callers"]}));
        let meta = &explored["data"]["sections"][0]["meta"];
        let explored_native = &meta["completeness"];
        for (form, completeness) in [
            ("incoming", &incoming["data"]["completeness"]),
            ("graph", &graph["data"]["completeness"]),
            ("explore", explored_native),
        ] {
            assert_ne!(completeness["status"], "complete", "{key} {form}");
            let sites = (&completeness["boundSites"], &completeness["unprovenSites"]);
            assert_eq!(sites, (&json!(bound), &json!(unbound)), "{key} {form}");
        }
        // A compact answer leaves out coverage without a gap (#1852).
        let coverage = &incoming["data"]["referenceCoverage"];
        assert_eq!(
            meta.get("referenceCoverage"),
            (coverage["gapDocuments"] != 0).then_some(coverage),
            "{key}: {meta}"
        );
    }
}
