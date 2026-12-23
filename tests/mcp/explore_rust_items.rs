#![cfg(feature = "test-support")]
//! Explore resolves associated items using the published semantic self-type proof.
use crate::explore_catalog::{Checkout, Session, success};
use crate::mcp_protocol::published_inactive_checkout;
use crate::semantic_batch_support::{BatchFixture, DocSpec};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::sync::{Arc, atomic::AtomicBool};
use trellis::mcp::catalog::ToolSet;
use trellis::semantic_batch::{
    BatchCounters, BatchLimits, LookupBudget, StageInput, StageOwner, stage_batch,
};
use trellis::semantic_import::{DestinationMutations, join_staged};
use trellis::store::Store;

const MANIFEST: &str = "[package]\nname = \"srv\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
const LIB: &str = r#"pub mod a;
mod backing;
mod inline {
    pub struct S;
    impl S { pub fn inner() {} }
}
fn scope() {
    trait LocalTrait { fn local_trait_item(); }
}
"#;
const TYPES: &str = r#"pub struct S;
pub trait Trait { fn required(&self); const VALUE: usize = 1; type Assoc; }
pub trait Used { fn via_trait(&self); }
pub enum E { A }
pub union U { value: usize }
pub struct Generic<T>(T);
pub type Alias = S;
pub use self::S as Reexported;
"#;
const IMPLS: &str = r#"use crate::a::S as Renamed;
impl Renamed { pub fn inherent() {} }
#[cfg(unix)]
impl Renamed { pub fn variant() {} }
#[cfg(not(unix))]
impl Renamed { pub fn variant() {} }
impl crate::a::Used for Renamed { fn via_trait(&self) {} }
impl crate::a::S { pub fn unproved() {} }
fn block() {
    struct Local;
    impl Local { fn hidden() {} }
    impl Renamed { pub fn local_impl() {} }
}
impl<T> crate::a::Generic<T> { pub fn general() {} }
impl crate::a::Generic<u8> { pub fn specialized() {} }
impl crate::a::E { pub const ZERO: Self = Self::A; }
impl crate::a::U { pub fn new() {} }
impl crate::a::Alias { pub fn alias_item() {} }
"#;
const MAIN: &str = r#"struct S;
impl srv::a::S { fn foreign() {} }
fn main() {}
"#;

const S: &str = "rust-analyzer cargo srv 0.1.0 a/S#";
const INLINE_S: &str = "rust-analyzer cargo srv 0.1.0 inline/S#";
const MAIN_S: &str = "rust-analyzer cargo srv-bin 0.1.0 S#";
const E: &str = "rust-analyzer cargo srv 0.1.0 a/E#";
const U: &str = "rust-analyzer cargo srv 0.1.0 a/U#";
const GENERIC: &str = "rust-analyzer cargo srv 0.1.0 a/Generic#";
const ALIAS: &str = "rust-analyzer cargo srv 0.1.0 a/Alias#";
const LOCAL: &str = "local 0";

/// One definition or use on a line containing a distinguishing fragment. A fragment
/// repeated by cfg variants supplies one occurrence at each copy.
fn document(path: &str, source: &str, occurrences: &[(&str, &str, &str, i32)]) -> DocSpec {
    let mut doc = DocSpec::new(path);
    for &(fragment, name, symbol, role) in occurrences {
        if role == 1 {
            let kind = match fragment.split_once(' ').unwrap().0 {
                "struct" => 49,
                "enum" => 11,
                "union" => 59,
                _ => 0,
            };
            doc = doc.symbol(symbol, kind, &[]);
        }
        let relative = fragment.find(name).unwrap();
        let mut found = false;
        for (line, text) in source.lines().enumerate() {
            if let Some(at) = text.find(fragment) {
                found = true;
                let start = at + relative;
                doc = doc.occurrence(
                    &[line as i32, start as i32, (start + name.len()) as i32],
                    &[],
                    symbol,
                    role,
                );
            }
        }
        assert!(found, "{path} has no {fragment:?}");
    }
    doc
}

pub(crate) async fn semantic_checkout(
    files: &[(&str, &str)],
    documents: Vec<DocSpec>,
) -> (Checkout, std::sync::mpsc::Sender<()>) {
    let temp = tempfile::tempdir().unwrap();
    let (identity, topology) = published_inactive_checkout(temp.path(), files);
    let store =
        trellis::testing::retry_admission(|| Store::open_for_tests(temp.path(), &identity.root));
    let mut batch = BatchFixture::from_published(&topology.index_db(&identity), &identity.root)
        .reference("rust-analyzer");
    batch.artifact("rust", documents);
    let (descriptor, hash) = batch.write(&identity.root.join(".trellis-assoc-fixture"));
    let cancel = Arc::new(AtomicBool::new(false));
    let limits = BatchLimits::PRODUCTION;
    let mut staged = stage_batch(
        &store,
        &StageInput::external(&identity.root).unwrap(),
        StageOwner {
            request_id: "explore-associated-items",
            incarnation: "test",
        },
        &descriptor,
        &hash,
        &limits,
        &mut BatchCounters::default(),
        &cancel,
    )
    .unwrap();
    let joined = join_staged(
        &mut staged,
        &store,
        store.index_baseline().unwrap(),
        &limits,
        &mut LookupBudget::new(&limits),
        &mut BatchCounters::default(),
        DestinationMutations::default(),
        &cancel,
    )
    .unwrap();
    let writer = store.publication_for_tests().unwrap();
    let pin = store
        .publish_semantic_batch(
            &joined,
            staged.stage_mut(),
            joined.destination_pin(),
            &writer,
            &cancel,
        )
        .unwrap();
    drop(writer);
    let snapshot = store.architecture_reference_snapshot_for_tests().unwrap();
    assert_eq!(snapshot.pin, pin);
    assert!(
        snapshot.documents.iter().any(|doc| {
            doc.semantic.anchors.iter().any(|anchor| {
                anchor.type_role
                    && matches!(
                        anchor.outcome,
                        trellis::references::SemanticOutcome::Internal(..)
                    )
            })
        }),
        "fixture must publish a current internal type-role anchor: {:?}",
        snapshot
            .documents
            .iter()
            .map(|doc| (&doc.key.path, &doc.semantic))
            .collect::<Vec<_>>()
    );
    drop(store);
    Checkout::pinned(temp, identity, topology, pin).await
}

fn lookup(session: &mut Session, target: &str) -> Value {
    session.explore(
        json!({"schemaVersion":1,"target":target,"kind":"symbol","aspects":["declaration"]}),
    )
}

fn misses(session: &mut Session, targets: &[&str]) {
    let mut unexpected = Vec::new();
    for &target in targets {
        let answer = lookup(session, target);
        let has_guidance = answer["error"]["candidates"]
            .as_array()
            .is_some_and(|candidates| !candidates.is_empty());
        if answer["error"]["code"] != "not_found" || !has_guidance {
            unexpected.push((target, answer));
        }
    }
    assert!(
        unexpected.is_empty(),
        "expected misses with candidates: {unexpected:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_rust_items_require_current_semantic_evidence() {
    let checkout = Checkout::with_files(&[
        ("Cargo.toml", MANIFEST),
        (
            "src/lib.rs",
            "struct S;\nimpl S { fn inherent() {} }\ntrait Trait { fn required(); }\n",
        ),
    ])
    .await;
    let mut session = checkout.session(ToolSet::Explore);
    misses(
        &mut session,
        &["Trait::required", "S::inherent", "crate::S::inherent"],
    );
    success(&lookup(&mut session, "src/lib.rs::S::inherent"));
}

/// #1742: a method in `impl super::T`, `impl self::T` or `impl crate::a::T` has the key its
/// own file spells, `path::T::method`. That key resolves, the written path does not, and the
/// miss's candidate teaches the canonical key.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn crate_relative_impls_resolve_by_their_canonical_keys() {
    let checkout = Checkout::with_files(&[
        ("Cargo.toml", MANIFEST),
        (
            "src/lib.rs",
            "pub struct Store;\npub mod a { pub struct T; }\nmod store;\n",
        ),
        (
            "src/store.rs",
            "struct Local;\n\
             impl super::Store { pub fn upward() {} }\n\
             impl self::Local { fn nearby() {} }\n\
             impl crate::a::T { pub fn faraway() {} }\n",
        ),
    ])
    .await;
    let mut session = checkout.session(ToolSet::Explore);
    for key in [
        "src/store.rs::Store::upward",
        "src/store.rs::Local::nearby",
        "src/store.rs::T::faraway",
    ] {
        let answer = lookup(&mut session, key);
        success(&answer);
        assert_eq!(answer["data"]["resolved"]["lookupKey"], key, "{answer}");
    }
    let written = lookup(&mut session, "src/store.rs::super::Store::upward");
    assert_eq!(written["error"]["code"], "not_found", "{written}");
    let labels: Vec<_> = written["error"]["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|candidate| candidate["label"].as_str())
        .collect();
    assert!(labels.contains(&"src/store.rs::Store::upward"), "{written}");
    assert!(
        !labels.iter().any(|label| label.contains("super::")),
        "{written}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_rust_items_follow_only_proved_types_and_direct_members() {
    let (checkout, _startup) = semantic_checkout(
        &[
            ("Cargo.toml", MANIFEST),
            ("src/lib.rs", LIB),
            ("src/a.rs", TYPES),
            ("src/backing.rs", IMPLS),
            ("src/main.rs", MAIN),
        ],
        vec![
            document(
                "src/lib.rs",
                LIB,
                &[
                    ("struct S;", "S", INLINE_S, 1),
                    ("impl S", "S", INLINE_S, 0),
                ],
            ),
            document(
                "src/a.rs",
                TYPES,
                &[
                    ("struct S;", "S", S, 1),
                    ("enum E", "E", E, 1),
                    ("union U", "U", U, 1),
                    ("struct Generic", "Generic", GENERIC, 1),
                    ("type Alias", "Alias", ALIAS, 1),
                ],
            ),
            document(
                "src/backing.rs",
                IMPLS,
                &[
                    ("impl Renamed", "Renamed", S, 0),
                    ("for Renamed", "Renamed", S, 0),
                    ("struct Local;", "Local", LOCAL, 1),
                    ("impl Local", "Local", LOCAL, 0),
                    ("a::Generic<T>", "Generic", GENERIC, 0),
                    ("a::Generic<u8>", "Generic", GENERIC, 0),
                    ("a::E", "E", E, 0),
                    ("a::U", "U", U, 0),
                    ("a::Alias", "Alias", ALIAS, 0),
                ],
            ),
            document(
                "src/main.rs",
                MAIN,
                &[("struct S;", "S", MAIN_S, 1), ("a::S", "S", S, 0)],
            ),
        ],
    )
    .await;
    let mut session = checkout.session(ToolSet::Explore);
    for (target, key) in [
        ("crate::a::S::inherent", "src/backing.rs::Renamed::inherent"),
        ("a::S::inherent", "src/backing.rs::Renamed::inherent"),
        ("S::inherent", "src/backing.rs::Renamed::inherent"),
        ("crate::inline::S::inner", "src/lib.rs::inline::S::inner"),
        ("Trait::required", "src/a.rs::Trait::required"),
        ("crate::a::Trait::VALUE", "src/a.rs::Trait::VALUE"),
        ("Trait::Assoc", "src/a.rs::Trait::Assoc"),
        ("Used::via_trait", "src/a.rs::Used::via_trait"),
        ("Generic::general", "src/backing.rs::Generic::general"),
        ("E::ZERO", "src/backing.rs::E::ZERO"),
        ("U::new", "src/backing.rs::U::new"),
        ("Alias::alias_item", "src/backing.rs::Alias::alias_item"),
    ] {
        let answer = lookup(&mut session, target);
        success(&answer);
        assert_eq!(
            answer["data"]["resolved"]["lookupKey"], key,
            "{target}: {answer}"
        );
    }
    let ambiguous = lookup(&mut session, "crate::a::S::variant");
    success(&ambiguous);
    assert!(ambiguous["data"]["resolved"].is_null(), "{ambiguous}");
    let variants = ambiguous["data"]["candidates"].as_array().unwrap();
    assert_eq!(variants.len(), 2, "{ambiguous}");
    assert_ne!(
        variants[0]["identity"]["syntaxId"],
        variants[1]["identity"]["syntaxId"]
    );
    for variant in variants {
        assert_eq!(variant["lookupKey"], "src/backing.rs::Renamed::variant");
    }
    misses(
        &mut session,
        &[
            "S::via_trait",
            "S::unproved",
            "S::local_impl",
            "Local::hidden",
            "LocalTrait::local_trait_item",
            "S::foreign",
            "Generic::specialized",
            "crate::S::inherent",
            "crate::S::inner",
            "crate::inline::S::inherent",
            "Reexported::inherent",
        ],
    );
}

// The hard trace uses all three as bare Type::method paths. Recreate their relevant
// module layout and headers with current Rust semantic bindings, replaying every
// matching call's original args (including its aspects and path scope).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_rust_items_resolve_hard_trace_targets() {
    let graph = "struct Enrichment<'a, 'b>(&'a &'b ());\n\
                 impl Enrichment<'_, '_> { fn steps() {} }\n";
    let http = "enum BrowserCoreRoute { Index }\nimpl BrowserCoreRoute { fn parse() {} }\n";
    let model = "pub struct FileExtraction;\n";
    let classes =
        "use crate::model::FileExtraction;\nimpl FileExtraction { fn extract_file() {} }\n";
    let enrichment = "rust-analyzer cargo srv 0.1.0 graph_read/Enrichment#";
    let browser = "rust-analyzer cargo srv 0.1.0 http/BrowserCoreRoute#";
    let extraction = "rust-analyzer cargo srv 0.1.0 model/FileExtraction#";
    let (checkout, _startup) = semantic_checkout(
        &[
            ("Cargo.toml", MANIFEST),
            (
                "src/lib.rs",
                "mod graph_read;\nmod http;\nmod model;\nmod classes;\n",
            ),
            ("src/graph_read.rs", graph),
            ("src/http.rs", http),
            ("src/model.rs", model),
            ("src/classes.rs", classes),
        ],
        vec![
            document(
                "src/graph_read.rs",
                graph,
                &[
                    ("struct Enrichment", "Enrichment", enrichment, 1),
                    ("impl Enrichment", "Enrichment", enrichment, 0),
                ],
            ),
            document(
                "src/http.rs",
                http,
                &[
                    ("enum BrowserCoreRoute", "BrowserCoreRoute", browser, 1),
                    ("impl BrowserCoreRoute", "BrowserCoreRoute", browser, 0),
                ],
            ),
            document(
                "src/model.rs",
                model,
                &[("struct FileExtraction", "FileExtraction", extraction, 1)],
            ),
            document(
                "src/classes.rs",
                classes,
                &[("impl FileExtraction", "FileExtraction", extraction, 0)],
            ),
        ],
    )
    .await;
    let fixture: Value = serde_json::from_str(include_str!(
        "../fixtures/explore-replay/hard-20261210-explore-calls.json"
    ))
    .unwrap();
    let mut session = checkout.session(ToolSet::Explore);
    let mut targets = BTreeSet::new();
    let mut count = 0;
    for call in fixture["calls"].as_array().unwrap() {
        let args = &call["args"];
        let target = args["target"].as_str().unwrap();
        let key = match target {
            "Enrichment::steps" => "src/graph_read.rs::Enrichment::steps",
            "BrowserCoreRoute::parse" => "src/http.rs::BrowserCoreRoute::parse",
            "FileExtraction::extract_file" => "src/classes.rs::FileExtraction::extract_file",
            _ => continue,
        };
        let answer = session.explore(args.clone());
        success(&answer);
        assert_eq!(
            answer["data"]["resolved"]["lookupKey"], key,
            "{target}: {answer}"
        );
        targets.insert(target);
        count += 1;
    }
    assert_eq!(targets.len(), 3);
    assert_eq!(count, 7);
}
