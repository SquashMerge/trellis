#![cfg(feature = "test-support")]
//! #1717: a Rust module path resolves through a module's `pub` or `pub(crate)` glob
//! re-exports, read from the glob's source module at lookup time, with named items
//! shadowing glob items, exact cardinality and a typed refusal past the chain bound.
use crate::explore_catalog::{Checkout, success};
use serde_json::{Value, json};
use trellis::mcp::catalog::ToolSet;

fn files() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            "Cargo.toml",
            "[package]\nname = \"globs\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        ),
        (
            "src/lib.rs",
            "pub mod prelude;\npub mod types;\npub mod sys;\npub mod chain;\npub mod shadow;\n\
             pub mod hidden;\npub mod deps;\npub mod far;\n",
        ),
        // A prelude: everything `pub` or `pub(crate)` in `types`, nothing private.
        ("src/prelude.rs", "pub use crate::types::*;\n"),
        (
            "src/types.rs",
            "pub struct Widget;\npub fn make() {}\npub(crate) struct Inner;\nfn secret() {}\n",
        ),
        // Per-platform modules: each `cfg` variant is one source.
        (
            "src/sys.rs",
            "#[cfg(unix)]\nmod unix;\n#[cfg(windows)]\nmod windows;\n\
             #[cfg(unix)]\npub use self::unix::*;\n#[cfg(windows)]\npub use self::windows::*;\n",
        ),
        (
            "src/sys/unix.rs",
            "pub struct Handle;\npub fn only_unix() {}\n",
        ),
        ("src/sys/windows.rs", "pub struct Handle;\n"),
        // `chain` globs `g1`, which globs `g2`, and so on to `g5`: `Two` is two hops away,
        // `Four` four, the most followed, and `Deep` five.
        (
            "src/chain.rs",
            "pub mod g1;\npub mod g2;\npub mod g3;\npub mod g4;\npub mod g5;\npub use g1::*;\n",
        ),
        ("src/chain/g1.rs", "pub use super::g2::*;\n"),
        (
            "src/chain/g2.rs",
            "pub use super::g3::*;\npub struct Two;\n",
        ),
        ("src/chain/g3.rs", "pub use super::g4::*;\n"),
        (
            "src/chain/g4.rs",
            "pub use super::g5::*;\npub struct Four;\n",
        ),
        ("src/chain/g5.rs", "pub struct Deep;\n"),
        // A named item, and a private named import, shadow the glob's items of their names.
        (
            "src/shadow.rs",
            "pub mod inner;\npub use inner::*;\npub struct Thing {}\n\
             #[allow(unused_imports)]\nuse crate::types::make;\n",
        ),
        (
            "src/shadow/inner.rs",
            "pub struct Thing;\npub struct Gadget;\npub fn make() {}\n",
        ),
        // A private glob re-exports nothing.
        (
            "src/hidden.rs",
            "mod inner;\n#[allow(unused_imports)]\nuse inner::*;\n",
        ),
        ("src/hidden/inner.rs", "pub struct Hid;\n"),
        // Trellis's own shape (`src/architecture_core/dependencies.rs`): a `pub(crate)`
        // glob of an inline module.
        (
            "src/deps.rs",
            "pub(crate) use staged::*;\n\nmod staged {\n    pub(crate) struct Staged;\n\
             \n    pub(crate) fn stage() {}\n}\n",
        ),
        // `far::Secret`: `a`'s private `Secret` shadows what `a`'s own glob brings in from
        // `b`, and a glob of `a` does not bring it in.
        ("src/far.rs", "pub mod a;\npub mod b;\npub use a::*;\n"),
        (
            "src/far/a.rs",
            "#[allow(dead_code)]\nstruct Secret;\npub use super::b::*;\n",
        ),
        ("src/far/b.rs", "pub struct Secret;\npub struct Open;\n"),
    ]
}

fn resolved_key(answer: &Value) -> &str {
    answer["data"]["resolved"]["lookupKey"]
        .as_str()
        .unwrap_or_default()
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

/// A prelude, a two-hop and a four-hop chain, a glob past a private-free module and
/// Trellis's own inline `pub(crate)` glob each resolve to the one defining declaration,
/// with or without an explicit kind.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_module_path_follows_pub_glob_reexports() {
    let checkout = Checkout::with_files(&files()).await;
    let mut session = checkout.session(ToolSet::Explore);
    for (target, key) in [
        ("prelude::Widget", "src/types.rs::Widget"),
        ("crate::prelude::make", "src/types.rs::make"),
        ("prelude::Inner", "src/types.rs::Inner"),
        ("sys::only_unix", "src/sys/unix.rs::only_unix"),
        ("chain::Two", "src/chain/g2.rs::Two"),
        ("chain::g1::Two", "src/chain/g2.rs::Two"),
        ("chain::Four", "src/chain/g4.rs::Four"),
        ("shadow::Gadget", "src/shadow/inner.rs::Gadget"),
        ("far::Open", "src/far/b.rs::Open"),
        ("deps::Staged", "src/deps.rs::staged::Staged"),
        ("deps::stage", "src/deps.rs::staged::stage"),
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

/// Per-platform glob sources give one candidate per `cfg` variant.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_module_path_through_cfg_globs_returns_the_variants() {
    let checkout = Checkout::with_files(&files()).await;
    let mut session = checkout.session(ToolSet::Explore);
    let answer = session.explore(json!({"schemaVersion":1,"target":"sys::Handle"}));
    success(&answer);
    assert!(answer["data"]["resolved"].is_null(), "{answer}");
    assert_eq!(
        candidate_keys(&answer),
        ["src/sys/unix.rs::Handle", "src/sys/windows.rs::Handle"],
        "{answer}"
    );
}

/// A named item shadows the glob item of its name, so the path names the item alone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_module_path_named_item_shadows_glob_item() {
    let checkout = Checkout::with_files(&files()).await;
    let mut session = checkout.session(ToolSet::Explore);
    let answer = session
        .explore(json!({"schemaVersion":1,"target":"shadow::Thing","aspects":["declaration"]}));
    success(&answer);
    assert_eq!(resolved_key(&answer), "src/shadow.rs::Thing", "{answer}");
    assert_eq!(answer["data"]["candidates"], json!([]), "{answer}");
}

/// Five glob hops pass the bound: `bounded_work` when nothing else matches.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_module_path_past_the_glob_bound_refuses() {
    let checkout = Checkout::with_files(&files()).await;
    let mut session = checkout.session(ToolSet::Explore);
    let answer = session.explore(json!({"schemaVersion":1,"target":"chain::Deep"}));
    assert_eq!(answer["error"]["code"], "bounded_work", "{answer}");
    // One hop fewer from `g1` is within the bound.
    let answer = session
        .explore(json!({"schemaVersion":1,"target":"chain::g1::Deep","aspects":["declaration"]}));
    success(&answer);
    assert_eq!(resolved_key(&answer), "src/chain/g5.rs::Deep", "{answer}");
}

/// Not brought in, so `not_found`: a private item behind a glob, an item behind a private
/// glob, a name a private named import shadows, an item a private item of its name shadows
/// on the way, and a name no glob source has.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_module_path_does_not_follow_hidden_glob_items() {
    let checkout = Checkout::with_files(&files()).await;
    let mut session = checkout.session(ToolSet::Explore);
    for target in [
        "prelude::secret",
        "hidden::Hid",
        "shadow::make",
        "far::Secret",
        "prelude::Missing",
    ] {
        let answer = session.explore(json!({"schemaVersion":1,"target":target}));
        assert_eq!(answer["error"]["code"], "not_found", "{target}: {answer}");
    }
}
