#![cfg(feature = "test-support")]
//! #1712: a Rust module path resolves through a module's named `pub` or `pub(crate)`
//! re-export, as the reference resolution proved its import, with exact cardinality and a
//! typed refusal past the resolver's chain bound.
use crate::explore_catalog::{Checkout, success};
use serde_json::{Value, json};
use trellis::mcp::catalog::ToolSet;

/// The 2026-12-14 benchmark's shapes: each item is defined in a child module and reached
/// through `pub use` (or `pub(crate) use`) in its parent; the last one takes two hops.
fn files() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            "Cargo.toml",
            "[package]\nname = \"srv\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        ),
        (
            "src/lib.rs",
            "extern crate alloc;\npub mod semantic_import;\npub mod semantic_batch;\n\
             pub mod chains;\npub mod mixed;\npub mod spots;\npub mod shallow;\n\
             pub mod twofold;\npub mod swapped;\npub mod dual;\n",
        ),
        (
            "src/semantic_import.rs",
            "mod measured;\nmod rejoin;\nmod staged;\npub use measured::MeasuredFacts;\n\
             pub use rejoin::{DestinationMutations, RejoinResult as Rejoined};\n\
             pub use staged::join_staged;\n",
        ),
        (
            "src/semantic_import/measured.rs",
            "pub struct MeasuredFacts<'a> {\n    pub name: &'a str,\n}\n",
        ),
        (
            "src/semantic_import/rejoin.rs",
            "pub struct DestinationMutations {\n    pub count: usize,\n}\npub struct RejoinResult;\n",
        ),
        ("src/semantic_import/staged.rs", "pub fn join_staged() {}\n"),
        (
            "src/semantic_batch.rs",
            "pub mod admit;\npub(crate) mod pathed;\npub(crate) mod retained;\n\
             pub use admit::{StageInput, StageOwner};\n\
             pub(crate) use retained::RetainedStageContinuation;\n",
        ),
        (
            "src/semantic_batch/admit.rs",
            "pub struct StageInput {\n    pub size: usize,\n}\npub enum StageOwner {\n    Daemon,\n}\n",
        ),
        (
            "src/semantic_batch/retained.rs",
            "mod continuation;\npub(crate) use continuation::RetainedStageContinuation;\n",
        ),
        (
            "src/semantic_batch/retained/continuation.rs",
            "pub(crate) struct RetainedStageContinuation;\n",
        ),
        // A `#[path]` module is out of scope: the re-export through it is not followed.
        (
            "src/semantic_batch/pathed.rs",
            "#[path = \"elsewhere.rs\"]\nmod inner;\npub(crate) use inner::ViaPath;\n",
        ),
        (
            "src/semantic_batch/pathed/elsewhere.rs",
            "pub(crate) struct ViaPath;\n",
        ),
        // `chains::cN::Deep` re-exports `cN+1`'s, down to `c7`, which defines it.
        (
            "src/chains.rs",
            "pub mod c1;\npub mod c2;\npub mod c3;\npub mod c4;\npub mod c5;\npub mod c6;\n\
             pub mod c7;\npub use c1::Deep;\npub use c6::Near;\n",
        ),
        ("src/chains/c1.rs", "pub use super::c2::{Deep, Far};\n"),
        ("src/chains/c2.rs", "pub use super::c3::{Deep, Far};\n"),
        ("src/chains/c3.rs", "pub use super::c4::{Deep, Far};\n"),
        ("src/chains/c4.rs", "pub use super::c5::{Deep, Far};\n"),
        ("src/chains/c5.rs", "pub use super::c6::{Deep, Far};\n"),
        (
            "src/chains/c6.rs",
            "pub use super::c7::{Deep, Far, Near};\n",
        ),
        (
            "src/chains/c7.rs",
            "pub struct Deep;\npub struct Far {}\npub struct Near;\n",
        ),
        // A function and a braced struct share a name in different namespaces; the struct
        // comes through a chain past the bound.
        (
            "src/mixed.rs",
            "#[allow(non_snake_case)]\npub fn Far() {}\npub use crate::chains::c1::Far;\n",
        ),
        // Two re-exports of `Far` at one key: a proved function, and a braced struct through a
        // chain past the bound. rustc accepts both, in their two namespaces.
        (
            "src/shallow.rs",
            "#[allow(non_snake_case)]\npub fn Far() {}\n",
        ),
        (
            "src/twofold.rs",
            "pub use crate::shallow::Far;\npub use crate::chains::c1::Far;\n",
        ),
        // The same two imports, the cut one first.
        (
            "src/swapped.rs",
            "pub use crate::chains::c1::Far;\npub use crate::shallow::Far;\n",
        ),
        // One import of `thing` binds a module and a function, in their two namespaces.
        ("src/dual.rs", "pub mod thing {}\npub fn thing() {}\n"),
        (
            "src/spots.rs",
            "mod types {\n    pub struct Item {\n        pub id: usize,\n    }\n}\n\
             mod funcs {\n    #[allow(non_snake_case)]\n    pub fn Item() {}\n}\n\
             mod extra {\n    pub struct Private;\n}\n\
             pub use types::Item;\npub use funcs::Item;\nuse extra::Private;\n\
             pub mod inline {\n    pub use super::types::Item as Shared;\n}\n\
             pub fn holder(_: Private) {\n    #[allow(unused_imports)]\n    \
             pub use crate::spots::types::Item as Inner;\n}\n\
             pub use std::collections::BTreeMap;\npub use alloc::vec::Vec;\n\
             pub use crate::dual::thing;\n",
        ),
    ]
}

fn resolved_key(answer: &Value) -> &str {
    answer["data"]["resolved"]["lookupKey"]
        .as_str()
        .unwrap_or_default()
}

/// Each benchmark spelling, a renamed re-export, a re-export in an inline module and a
/// two-hop chain resolve to the defining declaration, with or without an explicit kind. A
/// renaming `use` is an alias declaration of its own, which the path named before (#1671);
/// a proved re-export stands in for it, so the path still names one target.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_module_path_follows_named_pub_use_reexports() {
    let checkout = Checkout::with_files(&files()).await;
    let mut session = checkout.session(ToolSet::Default);
    for (target, key) in [
        (
            "semantic_import::DestinationMutations",
            "src/semantic_import/rejoin.rs::DestinationMutations",
        ),
        (
            "semantic_batch::StageInput",
            "src/semantic_batch/admit.rs::StageInput",
        ),
        (
            "semantic_import::join_staged",
            "src/semantic_import/staged.rs::join_staged",
        ),
        (
            "semantic_import::MeasuredFacts",
            "src/semantic_import/measured.rs::MeasuredFacts",
        ),
        (
            "crate::semantic_batch::RetainedStageContinuation",
            "src/semantic_batch/retained/continuation.rs::RetainedStageContinuation",
        ),
        (
            "semantic_batch::RetainedStageContinuation",
            "src/semantic_batch/retained/continuation.rs::RetainedStageContinuation",
        ),
        (
            "semantic_import::Rejoined",
            "src/semantic_import/rejoin.rs::RejoinResult",
        ),
        ("spots::inline::Shared", "src/spots.rs::types::Item"),
        ("chains::Near", "src/chains/c7.rs::Near"),
        // Four hops, the most the resolver follows.
        ("chains::c3::Deep", "src/chains/c7.rs::Deep"),
    ] {
        for kind in [None, Some("symbol")] {
            let mut arguments =
                json!({"schemaVersion":1,"target":target,"aspects":["declaration"]});
            if let Some(kind) = kind {
                arguments["kind"] = json!(kind);
            }
            let answer = session.explore(arguments);
            success(&answer);
            assert_eq!(resolved_key(&answer), key, "{target}: {answer}");
            assert_eq!(
                answer["data"]["candidates"],
                json!([]),
                "{target}: {answer}"
            );
        }
    }
}

fn candidate_keys(answer: &Value) -> Vec<&str> {
    let mut keys: Vec<&str> = answer["data"]["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|candidate| candidate["lookupKey"].as_str().unwrap())
        .collect();
    keys.sort_unstable();
    keys
}

/// One import that binds a module and a function of one name, in their two namespaces,
/// reaches both declarations: candidates only.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_module_path_through_one_reexport_of_two_declarations_returns_candidates() {
    let checkout = Checkout::with_files(&files()).await;
    let mut session = checkout.session(ToolSet::Default);
    let answer = session.explore(json!({"schemaVersion":1,"target":"spots::thing"}));
    success(&answer);
    assert!(answer["data"]["resolved"].is_null(), "{answer}");
    assert_eq!(
        candidate_keys(&answer),
        ["src/dual.rs::thing", "src/dual.rs::thing"],
        "{answer}"
    );
}

/// Two re-exports of one name in different namespaces are two targets: candidates only.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_module_path_through_two_reexports_returns_candidates() {
    let checkout = Checkout::with_files(&files()).await;
    let mut session = checkout.session(ToolSet::Default);
    let answer = session.explore(json!({"schemaVersion":1,"target":"spots::Item"}));
    success(&answer);
    assert!(answer["data"]["resolved"].is_null(), "{answer}");
    assert_eq!(
        candidate_keys(&answer),
        ["src/spots.rs::funcs::Item", "src/spots.rs::types::Item"],
        "{answer}"
    );
}

/// A chain past the resolver's bound refuses with `bounded_work` when nothing else
/// matches, and never overrides a target found otherwise: `mixed::Far` stays the function
/// it resolved to before re-exports were followed. `twofold::Far` and `swapped::Far`, whose
/// two imports share one key in either order, name the function the other import proved.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_module_path_past_the_chain_bound_refuses_without_other_targets() {
    let checkout = Checkout::with_files(&files()).await;
    let mut session = checkout.session(ToolSet::Default);
    for target in ["chains::Deep", "chains::c2::Deep", "crate::chains::c1::Far"] {
        let answer = session.explore(json!({"schemaVersion":1,"target":target}));
        assert_eq!(
            answer["error"]["code"], "bounded_work",
            "{target}: {answer}"
        );
    }
    let answer =
        session.explore(json!({"schemaVersion":1,"target":"mixed::Far","aspects":["declaration"]}));
    success(&answer);
    assert_eq!(resolved_key(&answer), "src/mixed.rs::Far", "{answer}");
    for target in ["twofold::Far", "swapped::Far"] {
        let answer =
            session.explore(json!({"schemaVersion":1,"target":target,"aspects":["declaration"]}));
        success(&answer);
        assert_eq!(
            resolved_key(&answer),
            "src/shallow.rs::Far",
            "{target}: {answer}"
        );
    }
}

/// Not followed, so `not_found`: the original name of a renamed re-export, a private `use`,
/// a `pub use` in a function body, a re-export of another crate (by path or through
/// `extern crate`), one through a `#[path]` module, and a package name as first segment.
/// The literal file-qualified key of a renaming `use` still names its alias declaration.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_module_path_does_not_follow_other_imports() {
    let checkout = Checkout::with_files(&files()).await;
    let mut session = checkout.session(ToolSet::Default);
    for target in [
        "semantic_import::RejoinResult",
        "spots::Private",
        "spots::holder::Inner",
        "spots::Inner",
        "spots::BTreeMap",
        "spots::Vec",
        "semantic_batch::pathed::ViaPath",
        "srv::semantic_import::DestinationMutations",
    ] {
        let answer = session.explore(json!({"schemaVersion":1,"target":target}));
        assert_eq!(answer["error"]["code"], "not_found", "{target}: {answer}");
    }
    let alias =
        session.explore(json!({"schemaVersion":1,"target":"src/semantic_import.rs::Rejoined"}));
    success(&alias);
    assert_eq!(
        resolved_key(&alias),
        "src/semantic_import.rs::Rejoined",
        "{alias}"
    );
}
