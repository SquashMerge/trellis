#![cfg(feature = "test-support")]
//! #1966: the callers of a function also list the uses that its callers by name leave out. The
//! rows come from real producer output (`tests/fixtures/uses`).
use crate::explore_catalog::{Checkout, Session, section, success};
use crate::semantic_batch_support::BatchFixture;
use protobuf::Message;
use serde_json::{Value, json};
use std::{
    fs,
    sync::{Arc, atomic::AtomicBool},
};
use trellis::{
    index_coordinator::IndexJobCoordinator,
    indexer::IndexOptions,
    semantic_batch::{BatchLimits, testing},
    store::{Store, topology::WorkspaceIdentity},
};

macro_rules! workspace {
    ($($path:literal),* $(,)?) => {
        &[$(($path, include_str!(concat!("../fixtures/uses/workspace/", $path)))),*]
    };
}
const FILES: &[(&str, &str)] = workspace![
    "Cargo.toml",
    "java/shop/Rates.java",
    "java/shop/Table.java",
    "pyproject.toml",
    "rates.py",
    "src/lib.rs",
    "src/rates.rs",
    "src/table.rs",
    "table.py",
    "ts/half.js",
    "ts/plain.js",
    "ts/rates.ts",
    "ts/table.tsx",
    "tsconfig.json",
];

fn captured(producer: &str) -> (&'static [&'static str], &'static [u8]) {
    match producer {
        "scip-java" => (&["java"], include_bytes!("../fixtures/uses/java.scip")),
        "pyrefly" => (&["python"], include_bytes!("../fixtures/uses/python.scip")),
        "rust-analyzer" => (&["rust"], include_bytes!("../fixtures/uses/rust.scip")),
        "scip-typescript" => (
            &["javascript", "typescript"],
            include_bytes!("../fixtures/uses/typescript.scip"),
        ),
        _ => unreachable!(),
    }
}

/// The workspace with `producer`'s captured output imported, then `edit` written and indexed
/// without a new producer run.
async fn imported(producer: &str, edit: Option<(&str, &str)>) -> Checkout {
    let temp = tempfile::tempdir().unwrap();
    let (identity, topology) = crate::mcp_protocol::published_inactive_checkout(temp.path(), FILES);
    let root = &identity.root;
    let store = trellis::testing::retry_admission(|| {
        Store::open(
            topology.clone(),
            WorkspaceIdentity::discover(Some(root), root)?,
        )
    });
    let native = store.index_baseline().unwrap();
    let mut batch =
        BatchFixture::from_published(&topology.index_db(&identity), root).reference(producer);
    let (languages, documents) = captured(producer);
    let docs: Vec<_> = languages
        .iter()
        .flat_map(|language| batch.paths(language))
        .collect();
    let mut index =
        scip::types::Index::parse_from_bytes(&batch.scip_bytes(languages[0], &docs)).unwrap();
    index.documents = scip::types::Index::parse_from_bytes(documents)
        .unwrap()
        .documents;
    let ordinal = batch.artifact_languages(languages, docs);
    batch.override_artifact_raw(ordinal, index.write_to_bytes().unwrap());
    let (descriptor, digest) = batch.write(&root.join(".trellis-semantic-batch"));
    let cancel = Arc::new(AtomicBool::new(false));
    let (mut admitted, joined, _) = testing::stage_and_join_admitted(
        &store,
        root,
        &descriptor,
        &digest,
        &BatchLimits::PRODUCTION,
        Default::default(),
        &cancel,
    )
    .unwrap();
    let writer = store.publication_for_tests().unwrap();
    let pin = store
        .publish_semantic_batch(&joined, admitted.stage_mut(), native, &writer, &cancel)
        .unwrap();
    drop(writer);
    drop(admitted);
    if let Some((path, text)) = edit {
        fs::write(root.join(path), text).unwrap();
        let writer = store.writer_session_for_tests().unwrap();
        let head = IndexJobCoordinator::prepare_with_session(&store, Some(pin), writer)
            .unwrap()
            .run_serving(&IndexOptions::new(root.clone()), &cancel, |_| {})
            .unwrap();
        assert_ne!(head, pin);
    }
    drop(store);
    Checkout::published(temp, identity, topology).await
}

fn callers(session: &mut Session, target: &str, extra: Value) -> Value {
    let mut arguments = json!({"schemaVersion":1,"kind":"symbol","target":target,
        "aspects":["callers"],"limit":50});
    arguments
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    let answer = session.explore(arguments);
    success(&answer);
    section(&answer, "callers").clone()
}

/// Each row as `file:line`, with `native` for a call by name or else the use's label, and `?`
/// for a use that may be a call.
fn lines(section: &Value) -> Vec<String> {
    let defaults = &section["meta"]["defaults"];
    section["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tagged| {
            let tag = tagged.get("type").unwrap_or(&defaults["type"]);
            let row = &tagged["row"];
            let path = row["path"]
                .as_str()
                .or_else(|| row["callerLookupKey"].as_str()?.split("::").next())
                .unwrap();
            let label = match tag.as_str().unwrap() {
                "use" => row["use"].as_str().unwrap(),
                "incoming_call" => "native",
                other => other,
            };
            let maybe = if row["maybeCall"] == true { "?" } else { "" };
            format!("{path}:{} {label}{maybe}", row["line"])
        })
        .collect()
}

async fn assert_uses(producer: &str, target: &str, expected: &[&str]) {
    let checkout = imported(producer, None).await;
    let mut session = checkout.session();
    let section = callers(&mut session, target, json!({}));
    assert_eq!(lines(&section), expected, "{section:#}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rust_callers_list_the_other_uses() {
    assert_uses(
        "rust-analyzer",
        "src/rates.rs::flat",
        &[
            "src/table.rs:6 native",
            "src/table.rs:3 reference",
            "src/table.rs:9 reference",
            "src/table.rs:12 reference?",
            "src/table.rs:15 reference?",
            "src/table.rs:18 reference?",
            "src/table.rs:22 call",
            "src/lib.rs:3 import",
            "src/lib.rs:3 import",
            "src/table.rs:1 import",
            "src/table.rs:20 import",
            "src/table.rs:20 import",
        ],
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn python_callers_list_the_other_uses() {
    assert_uses(
        "pyrefly",
        "rates.py::flat",
        &[
            "table.py:11 native",
            "table.py:7 reference",
            "table.py:7 reference",
            "table.py:15 reference",
            "table.py:19 reference",
            "table.py:23 reference?",
            "table.py:27 reference?",
            "table.py:30 reference",
            "table.py:35 reference?",
            // An assignment, which no producer marks: the label doesn't say it is read.
            "table.py:42 reference",
            "table.py:42 reference",
            "table.py:46 call",
            "table.py:4 import",
            "table.py:5 import",
            "table.py:5 import",
        ],
    )
    .await;
}

/// A JavaScript file's call of the TypeScript function is no native caller of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn typescript_callers_list_the_other_uses() {
    assert_uses(
        "scip-typescript",
        "ts/rates.ts::flat",
        &[
            "ts/table.tsx:9 native",
            "ts/plain.js:12 call",
            "ts/table.tsx:2 reference",
            "ts/table.tsx:2 reference",
            "ts/table.tsx:5 reference",
            "ts/table.tsx:6 reference",
            "ts/table.tsx:6 reference",
            "ts/table.tsx:12 reference",
            "ts/table.tsx:15 reference?",
            "ts/table.tsx:18 reference?",
            "ts/table.tsx:23 reference",
            "ts/table.tsx:24 reference",
            "ts/table.tsx:27 call",
            "ts/table.tsx:30 reference",
            "ts/plain.js:10 import",
            "ts/table.tsx:1 import",
            "ts/table.tsx:25 import",
            "ts/table.tsx:25 import",
        ],
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn javascript_callers_list_the_other_uses() {
    assert_uses(
        "scip-typescript",
        "ts/half.js::half",
        &[
            "ts/plain.js:4 native",
            "ts/plain.js:7 reference",
            "ts/plain.js:9 reference",
            "ts/plain.js:1 import",
        ],
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_callers_list_the_other_uses() {
    assert_uses(
        "scip-java",
        "java/shop/Rates.java::Rates::flat",
        &[
            "java/shop/Table.java:12 native",
            "java/shop/Table.java:9 reference",
            "java/shop/Table.java:16 reference",
            "java/shop/Table.java:20 reference?",
            // scip-java reports no name in an `import static`, so the import isn't listed.
        ],
    )
    .await;
}

/// A use of a method that a subclass may override names it, but doesn't prove what runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_a_function_with_one_body_is_bound_here() {
    let java = imported("scip-java", None).await;
    let rust = imported("rust-analyzer", None).await;
    for (checkout, target, expected) in [
        (&java, "java/shop/Rates.java::Rates::scaled", "pointsHere"),
        (&java, "java/shop/Rates.java::Rates::flat", "boundHere"),
        (&rust, "src/rates.rs::Rates::scaled", "boundHere"),
    ] {
        let section = callers(&mut checkout.session(), target, json!({"detail":"full"}));
        let uses: Vec<_> = section["rows"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["type"] == "use")
            .collect();
        assert!(!uses.is_empty(), "{target}: {section:#}");
        for row in uses {
            assert_eq!(row["row"]["bindingMatch"], expected, "{target}");
            assert_eq!(row["row"]["freshness"], "fresh");
            assert!(row["row"]["ownerSyntaxId"].is_string() && row["row"]["range"].is_object());
        }
    }
}

/// Pages of any size list the same rows in the same order, and the calls' status never waits
/// for, counts or rests on a use.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn uses_page_in_one_order_and_leave_the_calls_status_alone() {
    let checkout = imported("scip-typescript", None).await;
    let mut session = checkout.session();
    let target = "ts/rates.ts::flat";
    let whole = callers(&mut session, target, json!({}));
    let expected = lines(&whole);
    let total = expected.len();
    assert_eq!(whole["page"]["total"], total);
    assert_eq!(
        whole["meta"]["uses"],
        json!({"total":total - 1,"limits":["unresolvedUses"]})
    );
    let status = whole["meta"]["completeness"].clone();
    assert_eq!(status["boundSites"], 1, "{status}");
    let limits = status["limits"].as_array().unwrap();
    assert!(limits.contains(&json!("functionValues")));
    for limit in [1, 2, 4] {
        let mut paged = Vec::new();
        let mut offset = 0;
        loop {
            let page = callers(&mut session, target, json!({"limit":limit,"offset":offset}));
            if offset == 0 {
                assert_eq!(page["meta"]["completeness"], status, "limit {limit}");
            }
            paged.extend(lines(&page));
            match page["page"]["nextOffset"].as_u64() {
                Some(next) => offset = next,
                None => break,
            }
        }
        assert_eq!(paged, expected, "limit {limit}");
    }
    let full = callers(&mut session, target, json!({"detail":"full"}));
    crate::explore_restore::same_section(&whole, &full);
    // A selection of files applies to the rows and to the count.
    let one = callers(&mut session, target, json!({"paths":["ts/plain.js"]}));
    assert_eq!(one["meta"]["uses"]["total"], 2, "{one:#}");
    assert_eq!(
        lines(&one),
        ["ts/plain.js:12 call", "ts/plain.js:10 import"]
    );
}

/// Uses by evidence older than the index are counted and not listed, and so are the files that
/// changed since.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn uses_by_older_evidence_are_only_counted() {
    let target = "rates.py::flat";
    let before = callers(
        &mut imported("pyrefly", None).await.session(),
        target,
        json!({}),
    );
    let listed = before["meta"]["uses"]["total"].as_u64().unwrap();
    let added = imported("pyrefly", Some(("other.py", "def other():\n    pass\n"))).await;
    let after = callers(&mut added.session(), target, json!({}));
    assert_eq!(
        after["meta"]["uses"],
        json!({"total":0,"notFresh":listed,"filesNotChecked":1,"limits":["unresolvedUses"]}),
        "{after:#}"
    );
    let changed = imported("pyrefly", Some(("table.py", "from rates import flat\n"))).await;
    let after = callers(&mut changed.session(), target, json!({}));
    assert_eq!(after["meta"]["uses"]["total"], 0, "{after:#}");
    assert_eq!(after["meta"]["uses"]["filesNotChecked"], 1, "{after:#}");
}

/// Without type checker evidence nothing is listed, and the header says how many files that is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_evidence_lists_no_use() {
    let checkout = Checkout::with_files(FILES).await;
    let section = callers(&mut checkout.session(), "rates.py::flat", json!({}));
    assert_eq!(
        section["meta"]["uses"],
        json!({"total":0,"filesNotChecked":2,"limits":["unresolvedUses"]})
    );
}
