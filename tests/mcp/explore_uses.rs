#![cfg(feature = "test-support")]
//! #1966: the callers of a function also list the uses that its callers by name leave out. The
//! rows come from real producer output (`tests/fixtures/uses`).
use crate::explore_catalog::{Checkout, Session, section, success};
use crate::semantic_batch_support::BatchFixture;
use protobuf::Message;
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    sync::{Arc, atomic::AtomicBool},
};
use trellis::{
    index_coordinator::IndexJobCoordinator,
    indexer::IndexOptions,
    semantic_batch::{BatchLimits, testing},
    store::{
        Store,
        topology::{TopologyRoots, WorkspaceIdentity},
    },
};

macro_rules! workspace {
    ($($path:literal),* $(,)?) => {
        &[$(($path, include_str!(concat!("../fixtures/uses/workspace/", $path)))),*]
    };
}
pub(super) const FILES: &[(&str, &str)] = workspace![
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

pub(super) fn captured(producer: &str) -> (&'static [&'static str], &'static [u8]) {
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
    imported_files(FILES, producer, captured(producer), edit).await
}

/// `files` with `producer`'s captured output for its languages imported, then `edit` written and
/// indexed without a new producer run.
pub(crate) async fn imported_files(
    files: &[(&str, &str)],
    producer: &str,
    (languages, documents): (&'static [&'static str], &[u8]),
    edit: Option<(&str, &str)>,
) -> Checkout {
    let (temp, identity, topology, store) =
        imported_store(files, producer, (languages, documents), edit);
    drop(store);
    Checkout::published(temp, identity, topology).await
}

/// Write a batch with `producer`'s captured output for `languages`, as a run on the published
/// files does, and return its descriptor's path and digest.
pub(super) fn write_batch(
    index_db: &Path,
    root: &Path,
    producer: &str,
    (languages, documents): (&'static [&'static str], &[u8]),
) -> (std::path::PathBuf, String) {
    let mut batch = BatchFixture::from_published(index_db, root).reference(producer);
    let captured = scip::types::Index::parse_from_bytes(documents)
        .unwrap()
        .documents;
    let mut docs = Vec::new();
    for language in languages {
        for doc in batch.paths(language) {
            // As a run records a file that its producer left out: TypeScript reads no `twin.js`
            // beside `twin.ts`.
            if captured.iter().any(|found| found.relative_path == doc.path) {
                docs.push(doc);
            } else {
                batch.exclude(language, &doc.path, "failed");
            }
        }
    }
    let mut index =
        scip::types::Index::parse_from_bytes(&batch.scip_bytes(languages[0], &docs)).unwrap();
    index.documents = captured;
    let ordinal = batch.artifact_languages(languages, docs);
    batch.override_artifact_raw(ordinal, index.write_to_bytes().unwrap());
    batch.write(&root.join(".trellis-semantic-batch"))
}

/// The store of such a checkout, before a daemon serves it.
pub(crate) fn imported_store(
    files: &[(&str, &str)],
    producer: &str,
    (languages, documents): (&'static [&'static str], &[u8]),
    edit: Option<(&str, &str)>,
) -> (tempfile::TempDir, WorkspaceIdentity, TopologyRoots, Store) {
    let temp = tempfile::tempdir().unwrap();
    let (identity, topology) = crate::mcp_protocol::published_inactive_checkout(temp.path(), files);
    let root = &identity.root;
    let store = trellis::testing::retry_admission(|| {
        Store::open(
            topology.clone(),
            WorkspaceIdentity::discover(Some(root), root)?,
        )
    });
    let index_db = topology.index_db(&identity);
    import(&store, &index_db, root, producer, (languages, documents));
    if let Some(edit) = edit {
        index_edit(&store, root, edit);
    }
    (temp, identity, topology, store)
}

/// Import `producer`'s captured output, as after a run on the files as they are.
fn import(
    store: &Store,
    index_db: &Path,
    root: &Path,
    producer: &str,
    captured: (&'static [&'static str], &[u8]),
) {
    let (descriptor, digest) = write_batch(index_db, root, producer, captured);
    let native = store.index_baseline().unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let (mut admitted, joined, _) = testing::stage_and_join_admitted(
        store,
        root,
        &descriptor,
        &digest,
        &BatchLimits::PRODUCTION,
        Default::default(),
        &cancel,
    )
    .unwrap();
    let writer = store.publication_for_tests().unwrap();
    store
        .publish_semantic_batch(&joined, admitted.stage_mut(), native, &writer, &cancel)
        .unwrap();
}

/// Write one file and index it, without a new producer run.
pub(crate) fn index_edit(store: &Store, root: &Path, (path, text): (&str, &str)) {
    fs::write(root.join(path), text).unwrap();
    let pin = store.index_baseline().unwrap();
    let writer = store.writer_session_for_tests().unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let head = IndexJobCoordinator::prepare_with_session(store, Some(pin), writer)
        .unwrap()
        .run_serving(&IndexOptions::new(root.to_path_buf()), &cancel, |_| {})
        .unwrap();
    assert_ne!(head, pin);
}

pub(crate) fn callers(session: &mut Session, target: &str, extra: Value) -> Value {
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
pub(crate) fn lines(section: &Value) -> Vec<String> {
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
            "src/table.rs:18 reference",
            "src/table.rs:22 call",
            // Tests come after production code, although this file's path comes first.
            "src/lib.rs:7 reference",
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

/// A JavaScript file's call of the TypeScript function is one of its calls by name (#2005).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn typescript_callers_list_the_other_uses() {
    assert_uses(
        "scip-typescript",
        "ts/rates.ts::flat",
        &[
            "ts/plain.js:12 native",
            "ts/table.tsx:9 native",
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
            // `typeof flat` in a cast is a type, and `flat.name.trim()` calls `trim`.
            "ts/table.tsx:33 reference",
            "ts/table.tsx:36 reference",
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
            // Whether `applyAsInt` runs it is up to the interface, so it has no mark.
            "java/shop/Table.java:20 reference",
            // scip-java reports no name in an `import static`, so the import isn't listed.
        ],
    )
    .await;
}

/// A constructor is called by its class's name.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_constructors_callers_list_its_uses() {
    assert_uses(
        "scip-java",
        "java/shop/Rates.java::Rates::Rates",
        &[
            // scip-java's place for `Rates::new` in line 24 is no name, so it isn't listed.
            "java/shop/Table.java:25 reference?",
        ],
    )
    .await;
}

/// A JSX element runs the function it names, which only its framework's code calls.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_components_callers_list_its_elements() {
    assert_uses(
        "scip-typescript",
        "ts/rates.ts::Box",
        &["ts/table.tsx:30 reference?", "ts/table.tsx:1 import"],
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
        (&java, "java/shop/Rates.java::Rates::Rates", "boundHere"),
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
        json!({"total":total - 2,"limits":["unresolvedUses"]})
    );
    let status = whole["meta"]["completeness"].clone();
    assert_eq!(status["boundSites"], 2, "{status}");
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
    assert_eq!(one["meta"]["uses"]["total"], 1, "{one:#}");
    assert_eq!(
        lines(&one),
        ["ts/plain.js:12 native", "ts/plain.js:10 import"]
    );
    // #2005: the function is TypeScript, and a JavaScript file is a file to search for its calls.
    let status = crate::explore_catalog::completeness(&one);
    assert_eq!(status["status"], "complete", "{one:#}");
}

/// #2046: with current evidence and no waiting change, an answer with calls and uses is byte for
/// byte what it was before `boundBefore`, `editsNotIndexed` and older uses.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_answer_by_current_evidence_is_unchanged() {
    let checkout = imported("pyrefly", None).await;
    let mut answer = ask(&mut checkout.session(), "rates.py::flat", json!({}));
    // The pin and the temporary folder are no part of what is compared.
    for field in ["basis", "workspace"] {
        assert!(answer.as_object_mut().unwrap().remove(field).is_some());
    }
    let expected = include_str!("../fixtures/uses/fresh-callers.json");
    assert_eq!(answer.to_string(), expected.trim_end());
}

/// The answer about the callers of `target`.
fn ask(session: &mut Session, target: &str, extra: Value) -> Value {
    let mut arguments = json!({"schemaVersion":1,"kind":"symbol","target":target,
        "aspects":["callers"],"limit":50});
    let fields = arguments.as_object_mut().unwrap();
    fields.extend(extra.as_object().unwrap().clone());
    let answer = session.explore(arguments);
    success(&answer);
    answer
}

/// The `use` rows, with their defaults.
fn uses(section: &Value) -> Vec<Value> {
    crate::explore_catalog::expanded_rows(section)
        .into_iter()
        .filter(|row| row["type"] == "use")
        .map(|mut row| row["row"].take())
        .collect()
}

fn use_lines(section: &Value) -> Vec<String> {
    let mut all = lines(section);
    all.retain(|line| !line.ends_with(" native"));
    all
}

/// The checkout after `edit`: before its evidence has caught up, which its startup, held until
/// the sender drops, would do, and after.
async fn edited(
    producer: &str,
    edit: (&str, &str),
) -> [(Checkout, Option<std::sync::mpsc::Sender<()>>); 2] {
    let (temp, identity, topology, store) =
        imported_store(FILES, producer, captured(producer), Some(edit));
    assert!(store.semantic_catch_up_pending_for_tests().unwrap());
    drop(store);
    let (held, release) = Checkout::held(temp, identity, topology).await;
    [
        (held, Some(release)),
        (imported(producer, Some(edit)).await, None),
    ]
}

/// Every use and every call of `section` is by older evidence, and nothing is proved.
fn assert_only_older(section: &Value) {
    for row in crate::explore_catalog::expanded_rows(section) {
        assert_eq!(row["row"]["freshness"], "possiblyStale", "{section:#}");
        assert_ne!(row["row"]["bindingMatch"], "boundHere", "{section:#}");
        if row["type"] == "use" {
            assert_eq!(row["row"]["bindingMatch"], "pointsHere", "{section:#}");
        }
    }
    let status = &section["meta"]["completeness"];
    assert_eq!(status["boundSites"], 0, "{section:#}");
}

/// #2046: an edit of another file, or of the function's own, leaves the uses in unchanged files
/// in the list. They prove nothing, and neither do the calls that were resolved before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn uses_by_older_evidence_stay_listed_without_proof() {
    let target = "rates.py::flat";
    let before = callers(
        &mut imported("pyrefly", None).await.session(),
        target,
        json!({}),
    );
    let total = before["meta"]["uses"]["total"].as_u64().unwrap();
    assert!(
        uses(&before)
            .iter()
            .all(|row| row["bindingMatch"] == "boundHere")
    );
    assert_eq!(before["meta"]["completeness"]["boundSites"], 1);
    assert!(before["meta"]["completeness"].get("boundBefore").is_none());
    for edit in [
        ("other.py", "def other():\n    pass\n"),
        ("rates.py", "def flat(amount):\n    return amount // 20\n"),
    ] {
        for (checkout, _release) in edited("pyrefly", edit).await {
            let mut session = checkout.session();
            let answer = ask(&mut session, target, json!({}));
            let after = section(&answer, "callers");
            assert_eq!(lines(after), lines(&before), "{after:#}");
            assert_only_older(after);
            assert_eq!(
                after["meta"]["uses"],
                json!({"total":total,"notFresh":total,"filesNotChecked":1,
                    "limits":["unresolvedUses"]}),
                "{after:#}"
            );
            assert_eq!(after["meta"]["defaults"]["freshness"], "possiblyStale");
            let status = &after["meta"]["completeness"];
            assert_eq!(status["boundBefore"], 1, "{after:#}");
            assert_eq!(status["unprovenBindings"], json!({"stale":1}), "{after:#}");
            assert_eq!(status["status"], "listed", "{after:#}");
            // Pages of any size list the same rows, and each counts the whole list.
            for limit in [1, 4] {
                let mut paged = Vec::new();
                let mut offset = json!(0);
                while !offset.is_null() {
                    let page = callers(
                        &mut session,
                        target,
                        json!({"limit":limit,"offset":offset,"expectedBasis":answer["basis"]}),
                    );
                    assert_eq!(&page["meta"]["completeness"], status, "{page:#}");
                    assert_eq!(page["meta"]["uses"], after["meta"]["uses"], "{page:#}");
                    paged.extend(lines(&page));
                    offset = page["page"]["nextOffset"].clone();
                }
                assert_eq!(paged, lines(after), "limit {limit}");
            }
            let full = callers(&mut session, target, json!({"detail":"full"}));
            // One section's labels are the answer's.
            let mut short = after.clone();
            short["meta"]["labels"] = json!({"warnings":answer["warnings"]});
            crate::explore_restore::same_section(&short, &full);
            // Which older version of the index the evidence was made for is no part of a use.
            let rows = crate::explore_catalog::typed_rows(&full);
            for row in rows.iter().filter(|row| row["type"] == "use") {
                assert!(row["row"].get("projection").is_none(), "{row}");
                assert!(!row.to_string().contains("asis"), "{row}");
            }
            let note = &full["meta"]["native"]["incoming"]["uses"]["note"];
            assert!(note.as_str().unwrap().contains("a different declaration"));
        }
    }
}

/// #2046: a file that no longer matches the evidence has no use in the list, and its calls
/// aren't among those resolved before. A renamed function takes none along.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn uses_in_a_changed_file_or_of_an_old_name_are_not_listed() {
    let caller = "from rates import flat\n\n\ndef direct():\n    return flat(3)\n";
    let renamed = "def level(amount):\n    return amount // 10\n";
    for (edit, target) in [
        (("table.py", caller), "rates.py::flat"),
        (("rates.py", renamed), "rates.py::level"),
    ] {
        for (checkout, _release) in edited("pyrefly", edit).await {
            let after = callers(&mut checkout.session(), target, json!({}));
            assert_eq!(after["meta"]["uses"]["total"], 0, "{after:#}");
            assert!(after["meta"]["uses"].get("notFresh").is_none(), "{after:#}");
            assert!(after["meta"]["uses"]["filesNotChecked"].as_u64() >= Some(1));
            assert!(uses(&after).is_empty(), "{after:#}");
            let status = &after["meta"]["completeness"];
            assert_eq!(status["boundSites"], 0, "{after:#}");
            assert!(status.get("boundBefore").is_none(), "{after:#}");
        }
    }
}

/// The `staleEvidence` warnings of the callers of `target`, in a compact and in a full answer.
pub(crate) fn stale_warnings(
    session: &mut Session,
    target: &str,
    extra: &Value,
) -> [Vec<Value>; 2] {
    ["compact", "full"].map(|detail| {
        let mut arguments = extra.clone();
        arguments["detail"] = json!(detail);
        let mut warnings = ask(session, target, arguments)["warnings"].take();
        let mut warnings = warnings
            .as_array_mut()
            .map(std::mem::take)
            .unwrap_or_default();
        warnings.retain(|warning| warning["code"] == "staleEvidence");
        warnings
    })
}

/// #2088: a component whose only uses are in the edited file, before and after the evidence has
/// caught up, and after another edit. No row is left, so the warning says that there were some.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn uses_that_an_edit_left_out_have_a_warning() {
    let target = "ts/rates.ts::Box";
    let producer = "scip-typescript";
    let table = FILES.iter().find(|(path, _)| *path == "ts/table.tsx");
    let table = format!("{}// edited\n", table.unwrap().1);
    let edit = ("ts/table.tsx", &*table);
    let [held, settled] = edited(producer, edit).await;
    let (temp, identity, topology, store) =
        imported_store(FILES, producer, captured(producer), Some(edit));
    index_edit(&store, &identity.root, ("ts/new.ts", "export {};\n"));
    drop(store);
    let twice = (Checkout::published(temp, identity, topology).await, None);
    for (checkout, _release) in [held, settled, twice] {
        let mut session = checkout.session();
        let after = callers(&mut session, target, json!({}));
        assert_eq!(after["meta"]["uses"]["total"], 0, "{after:#}");
        assert!(after["meta"]["uses"].get("notFresh").is_none(), "{after:#}");
        let status = crate::explore_catalog::completeness(&after);
        assert_eq!(status["status"], "complete", "{after:#}");
        let [compact, full] = stale_warnings(&mut session, target, &json!({}));
        assert_eq!(compact, [json!({"code":"staleEvidence"})]);
        assert_eq!(full.len(), 1);
        let message = full[0]["message"].as_str().unwrap();
        assert!(message.contains("can't be listed"), "{message}");
        // Every page has it, also one that isn't the first.
        let page = json!({"limit":1,"offset":1});
        let [_, full] = stale_warnings(&mut session, "ts/rates.ts::flat", &page);
        let message = full[0]["message"].as_str().unwrap();
        assert!(message.contains("can't be listed"), "{message}");
        // A file that had no use, or isn't searched, says nothing.
        for path in ["ts/plain.js", "ts/half.js"] {
            let none = stale_warnings(&mut session, target, &json!({"paths":[path]}));
            assert!(none.concat().is_empty(), "{path}: {none:?}");
        }
    }
}

/// #2088: the warning is about uses in files without usable evidence. There is none with current
/// evidence, for a file that never had any, or for one that had no use.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_is_left_out_by_current_or_missing_evidence() {
    let target = "ts/rates.ts::Box";
    let producer = "scip-typescript";
    let none: [Vec<Value>; 2] = [vec![], vec![]];
    let fresh = imported(producer, None).await;
    let mut session = fresh.session();
    assert_eq!(stale_warnings(&mut session, target, &json!({})), none);
    let text = "import { Box } from './rates';\nexport const box = Box;\n";
    let had_none = "export const other = 1;\n";
    for (path, text) in [("ts/new.ts", text), ("ts/half.js", had_none)] {
        for (checkout, _release) in edited(producer, (path, text)).await {
            let mut session = checkout.session();
            let only = json!({"paths":[path]});
            let after = callers(&mut session, target, only.clone());
            assert_eq!(after["meta"]["uses"]["filesNotChecked"], 1, "{after:#}");
            assert_eq!(stale_warnings(&mut session, target, &only), none, "{path}");
        }
    }
}

/// #2088: evidence that was cut short or has a gap (#1979) counts as not checked, but what it says
/// is listed. So nothing is left out.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_use_in_a_file_with_a_gap_is_not_left_out() {
    let producer = "scip-typescript";
    for (capped, other) in [(1, 0), (0, 1)] {
        let (temp, identity, topology, store) =
            imported_store(FILES, producer, captured(producer), None);
        drop(store);
        rusqlite::Connection::open(topology.index_db(&identity))
            .unwrap()
            .execute_batch(&format!(
                "UPDATE semantic_coverage SET state='partial',diagnostic='unsupported_native_gap'
                     WHERE path='ts/table.tsx';
                 INSERT OR REPLACE INTO semantic_coverage_reasons
                     SELECT payload_id,NULL,0,0,0,{other},{capped},0,0 FROM semantic_coverage
                     WHERE path='ts/table.tsx' AND payload_id IS NOT NULL;"
            ))
            .unwrap();
        let checkout = Checkout::published(temp, identity, topology).await;
        let mut session = checkout.session();
        let target = "ts/rates.ts::Box";
        let section = callers(&mut session, target, json!({}));
        assert_eq!(section["meta"]["uses"]["total"], 2, "{section:#}");
        assert_eq!(section["meta"]["uses"]["filesNotChecked"], 1, "{section:#}");
        let warnings = stale_warnings(&mut session, target, &json!({}));
        assert!(warnings.concat().is_empty(), "{warnings:?}");
    }
}

/// #2088: Java's `new Rates()` names the class, but no call by name lists it, so an edit of its
/// file leaves it out.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_java_constructors_use_is_left_out_by_an_edit() {
    let path = "java/shop/Table.java";
    let table = FILES.iter().find(|(known, _)| *known == path);
    let table = format!("{}// edited\n", table.unwrap().1);
    let target = "java/shop/Rates.java::Rates::Rates";
    for (edit, expected) in [(None, 0), (Some((path, &*table)), 1)] {
        let checkout = imported("scip-java", edit).await;
        for warnings in stale_warnings(&mut checkout.session(), target, &json!({})) {
            assert_eq!(warnings.len(), expected, "{edit:?} {warnings:?}");
        }
    }
}

/// #2088: once the type checker has run on the edited file, its uses are listed again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_type_checker_run_ends_the_warning() {
    let producer = "scip-typescript";
    let table = FILES.iter().find(|(path, _)| *path == "ts/table.tsx");
    // At the end, so what the type checker said still holds.
    let table = format!("{}// edited\n", table.unwrap().1);
    let edit = ("ts/table.tsx", &*table);
    let (temp, identity, topology, store) =
        imported_store(FILES, producer, captured(producer), Some(edit));
    let index_db = topology.index_db(&identity);
    import(
        &store,
        &index_db,
        &identity.root,
        producer,
        captured(producer),
    );
    drop(store);
    let checkout = Checkout::published(temp, identity, topology).await;
    let mut session = checkout.session();
    let after = callers(&mut session, "ts/rates.ts::Box", json!({}));
    assert_eq!(after["meta"]["uses"]["total"], 2, "{after:#}");
    let warnings = stale_warnings(&mut session, "ts/rates.ts::Box", &json!({}));
    assert!(warnings.concat().is_empty(), "{warnings:?}");
}

/// #2046: a documented limit. A new function under an old name, or a Rust `impl` block above
/// another, has the syntax ID that the evidence means, so it gets the other's uses and calls.
/// None is proof.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reused_syntax_id_gets_older_uses_that_prove_nothing() {
    let new =
        "def flat_old(amount):\n    return amount // 10\n\n\ndef flat(other):\n    return other\n";
    for (checkout, _release) in edited("pyrefly", ("rates.py", new)).await {
        let mut session = checkout.session();
        let after = callers(&mut session, "rates.py::flat", json!({}));
        assert!(!uses(&after).is_empty(), "{after:#}");
        assert_only_older(&after);
        let status = &after["meta"]["completeness"];
        assert_eq!(status["boundBefore"], 1, "{after:#}");
        assert_ne!(status["status"], "complete", "{after:#}");
        let old = callers(&mut session, "rates.py::flat_old", json!({}));
        assert_eq!(old["meta"]["uses"]["total"], 0, "{old:#}");
    }
    let rates = FILES.iter().find(|(path, _)| *path == "src/rates.rs");
    let above = rates.unwrap().1.replace(
        "impl Rates {",
        "pub struct Other;\nimpl Other {\n    pub fn scaled(amount: u32) -> u32 {\n        amount\n    }\n}\nimpl Rates {",
    );
    for (checkout, _release) in edited("rust-analyzer", ("src/rates.rs", &above)).await {
        let mut session = checkout.session();
        let other = callers(&mut session, "src/rates.rs::Other::scaled", json!({}));
        assert_eq!(
            lines(&other),
            [
                "src/table.rs:3 reference",
                "src/table.rs:9 reference",
                "src/table.rs:1 import"
            ][..2],
            "{other:#}"
        );
        assert_only_older(&other);
        let own = callers(&mut session, "src/rates.rs::Rates::scaled", json!({}));
        assert_eq!(own["meta"]["uses"]["total"], 0, "{own:#}");
    }
}

/// #2046: until the evidence has caught up, an unchanged file has no use in the list if a
/// setting changed, or if something else it refers to is gone. It counts as not checked.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn uses_are_missing_from_unchanged_files_until_the_evidence_catches_up() {
    let rates = FILES.iter().find(|(path, _)| *path == "ts/rates.ts");
    let (tag, _) = rates.unwrap().1.split_once("export function Box").unwrap();
    let (flat, _) = tag.split_once("export function tag").unwrap();
    let settings = FILES.iter().find(|(path, _)| *path == "tsconfig.json");
    let settings = settings.unwrap().1.replace("es2022", "es2021");
    for (edit, missing) in [
        (("ts/rates.ts", flat), &["ts/table.tsx"][..]),
        (
            ("tsconfig.json", &*settings),
            &["ts/table.tsx", "ts/plain.js"],
        ),
    ] {
        let target = "ts/rates.ts::flat";
        let [(held, _release), (settled, _)] = edited("scip-typescript", edit).await;
        let after = callers(&mut settled.session(), target, json!({}));
        let pending = callers(&mut held.session(), target, json!({}));
        let from = |line: &String| missing.iter().any(|path| line.starts_with(path));
        let (mut listed, all) = (use_lines(&pending), use_lines(&after));
        assert!(
            missing
                .iter()
                .all(|path| all.iter().any(|line| line.starts_with(path)))
        );
        assert!(!listed.iter().any(from), "{}: {pending:#}", edit.0);
        listed.extend(all.iter().filter(|line| from(line)).cloned());
        listed.sort();
        let mut all = all.clone();
        all.sort();
        assert_eq!(listed, all, "{}", edit.0);
        // The edited file, or every file the setting is about.
        let unchecked = if edit.0 == "tsconfig.json" {
            FILES
                .iter()
                .filter(|(path, _)| path.starts_with("ts/"))
                .count()
        } else {
            1 + missing.len()
        };
        assert_eq!(pending["meta"]["uses"]["filesNotChecked"], unchecked);
    }
}

/// #2046: evidence of one file can be older than that of another. In one list each row says
/// which it is, and only a page with an older row warns of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn current_and_older_uses_are_told_apart_in_one_list() {
    let producer = "scip-typescript";
    let (temp, identity, topology, store) =
        imported_store(FILES, producer, captured(producer), None);
    drop(store);
    // As if the evidence of this file alone rested on something that changed.
    let changed = rusqlite::Connection::open(topology.index_db(&identity))
        .unwrap()
        .execute(
            "UPDATE semantic_coverage_freshness SET freshness='possiblyStale' WHERE tuple_id IN
                (SELECT tuple_id FROM semantic_coverage WHERE path='ts/plain.js')",
            [],
        )
        .unwrap();
    assert_eq!(changed, 1);
    let checkout = Checkout::published(temp, identity, topology).await;
    let mut session = checkout.session();
    let target = "ts/rates.ts::flat";
    for detail in ["compact", "full"] {
        let after = callers(&mut session, target, json!({"detail":detail}));
        let rows = uses(&after);
        for row in &rows {
            let path = row["path"].as_str().or(row["document"]["path"].as_str());
            let key = row["callerLookupKey"].as_str();
            let older = path.or(key).unwrap().starts_with("ts/plain.js");
            let expected = if older {
                ["possiblyStale", "pointsHere"]
            } else {
                ["fresh", "boundHere"]
            };
            assert_eq!(
                [&row["freshness"], &row["bindingMatch"]],
                expected,
                "{after:#}"
            );
        }
        let header = if detail == "full" {
            &after["meta"]["native"]["incoming"]["uses"]
        } else {
            &after["meta"]["uses"]
        };
        assert_eq!(header["total"], rows.len(), "{after:#}");
        assert_eq!(header["notFresh"], 1, "{after:#}");
        let total = after["page"]["total"].as_u64().unwrap();
        let mut warned = 0;
        for offset in 0..total {
            let answer = ask(
                &mut session,
                target,
                json!({"detail":detail,"limit":1,"offset":offset}),
            );
            let page = section(&answer, "callers");
            let rows = crate::explore_catalog::expanded_rows(page);
            let older = rows[0]["row"]["freshness"] == "possiblyStale";
            let codes = crate::explore_catalog::codes(&answer);
            let stale = codes
                .iter()
                .filter(|code| **code == "staleEvidence")
                .count();
            assert_eq!(stale, usize::from(older), "{answer:#}");
            warned += stale;
        }
        // The call and the import in the JavaScript file.
        assert_eq!(warned, 2);
    }
}

/// #2046: a page with only older uses has the warning once, and a list without a call has no
/// call that was resolved before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_of_older_uses_alone_has_the_stale_warning() {
    let added = ("src/other.rs", "pub fn other() {}\n");
    for (checkout, _release) in edited("rust-analyzer", added).await {
        let mut session = checkout.session();
        for detail in ["compact", "full"] {
            let answer = ask(
                &mut session,
                "src/rates.rs::Rates::scaled",
                json!({"detail":detail}),
            );
            let after = section(&answer, "callers");
            assert_eq!(uses(after).len(), 2, "{answer:#}");
            assert_eq!(after["page"]["total"], 2, "{answer:#}");
            let mut codes = crate::explore_catalog::codes(&answer);
            codes.retain(|code| *code == "staleEvidence");
            assert_eq!(codes, ["staleEvidence"], "{answer:#}");
            let status = crate::explore_catalog::completeness(after);
            assert!(status.get("boundBefore").is_none(), "{answer:#}");
        }
    }
}

/// #2046: a static method's calls lose their direct dispatch while its file differs from the
/// one the evidence is about, at the latest once the evidence has caught up.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn calls_of_a_method_in_a_changed_file_may_not_count_as_resolved_before() {
    let target = "java/shop/Rates.java::Rates::flat";
    let rates = FILES
        .iter()
        .find(|(path, _)| *path == "java/shop/Rates.java");
    let body = rates.unwrap().1.replace("10", "20");
    assert_ne!(body, rates.unwrap().1);
    let counts = |section: &Value| {
        assert_only_older(section);
        section["meta"]["completeness"]["boundBefore"].as_u64()
    };
    let [(held, _release), (settled, _)] =
        edited("scip-java", ("java/shop/Rates.java", &body)).await;
    let pending = counts(&callers(&mut held.session(), target, json!({})));
    let after = counts(&callers(&mut settled.session(), target, json!({})));
    assert!(
        after <= pending && pending <= Some(1),
        "{pending:?} {after:?}"
    );
    assert_eq!(after, None);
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

/// The arguments that ask for the callers in [`mixed`], with `arguments` added.
fn target_callers(arguments: Value) -> Value {
    let mut all = json!({"schemaVersion":1,"kind":"symbol","target":"src/endpoint.rs::target",
        "aspects":["callers"]});
    all.as_object_mut()
        .unwrap()
        .extend(arguments.as_object().unwrap().clone());
    all
}

/// An answer about the callers in [`mixed`].
fn page(session: &mut Session, arguments: Value) -> Value {
    let answer = session.explore(target_callers(arguments));
    assert!(answer.get("error").is_none(), "{answer}");
    answer
}

/// One native call, three producer calls, two producer references, then one use in each of
/// `functions` functions.
pub(crate) async fn mixed(functions: usize) -> Checkout {
    let world = crate::graph_query_store::ReferenceCheckout::publish_used(functions);
    Checkout::published(world.temp, world.identity, world.topology).await
}

/// One list of native calls, producer calls, producer references and uses gives the same rows
/// on pages of any size, read at one basis. The calls' status is final once only uses follow.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pinned_list_of_calls_producer_rows_and_uses_pages_without_a_gap() {
    let checkout = mixed(4).await;
    let mut session = checkout.session();
    for detail in ["compact", "full"] {
        let whole = page(&mut session, json!({"limit":50,"detail":detail}));
        let types: Vec<_> = crate::explore_catalog::typed_rows(section(&whole, "callers"))
            .iter()
            .map(|row| row["type"].as_str().unwrap().to_owned())
            .collect();
        let mut expected = vec!["incoming_call"];
        expected.extend(["producerCalls"; 3]);
        expected.extend(["references"; 2]);
        expected.extend(["use"; 4]);
        assert_eq!(types, expected, "{whole:#}");
        let status = |answer: &Value| {
            crate::explore_catalog::completeness(section(answer, "callers")).clone()
        };
        let rows = |answer: &Value| -> Vec<Value> {
            crate::explore_catalog::expanded_rows(section(answer, "callers"))
                .into_iter()
                .map(|mut row| {
                    if detail == "full" {
                        // Other fields point into the page's own header.
                        return json!({"type":row["type"],"range":row["row"]["range"]});
                    }
                    // Only a page's first call carries the status.
                    row["row"].as_object_mut().unwrap().remove("list");
                    row
                })
                .collect()
        };
        for limit in [1, 2, 3, 5, 7] {
            let mut paged = Vec::new();
            let mut offset = json!(0);
            while !offset.is_null() {
                let answer = page(
                    &mut session,
                    json!({"limit":limit,"detail":detail,"offset":offset,
                        "expectedBasis":whole["basis"]}),
                );
                paged.extend(rows(&answer));
                let calls_left = paged.len() < 6;
                if detail == "full" {
                    assert_eq!(status(&answer)["truncated"], calls_left, "{answer:#}");
                }
                if !calls_left {
                    assert_eq!(status(&answer)["boundSites"], status(&whole)["boundSites"]);
                    assert_eq!(status(&answer)["status"], status(&whole)["status"]);
                }
                offset = section(&answer, "callers")["page"]["nextOffset"].clone();
            }
            assert_eq!(paged, rows(&whole), "{detail} {limit}");
        }
    }
}

/// With more uses than a read may count, every page lists the calls and the producer rows as
/// usual and no use, and its header says why.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn too_many_uses_leave_every_page_its_calls() {
    // SAFETY: nextest gives this test its own process, and nothing reads the environment yet:
    // each thread takes its limit from it once, when it first needs one.
    unsafe { std::env::set_var("TRELLIS_TEST_SITE_LIMIT", "6") };
    let checkout = mixed(8).await;
    let mut session = checkout.session();
    for detail in ["compact", "full"] {
        let mut types = Vec::new();
        let mut offset = json!(0);
        let mut basis = json!(null);
        while !offset.is_null() {
            let mut arguments = json!({"limit":2,"detail":detail,"offset":offset});
            if !basis.is_null() {
                arguments["expectedBasis"] = basis;
            }
            let answer = page(&mut session, arguments);
            basis = answer["basis"].clone();
            let callers = section(&answer, "callers");
            types.extend(
                crate::explore_catalog::typed_rows(callers)
                    .iter()
                    .map(|row| row["type"].as_str().unwrap().to_owned()),
            );
            assert_eq!(callers["page"]["total"], 6, "{answer:#}");
            let uses = if detail == "full" {
                let uses = &callers["meta"]["native"]["incoming"]["uses"];
                let note = uses["note"].as_str().unwrap();
                assert!(note.contains("too many"), "{note}");
                uses
            } else {
                &callers["meta"]["uses"]
            };
            assert_eq!(uses["notListed"], "tooMany", "{answer:#}");
            for count in ["total", "notFresh"] {
                assert!(uses.get(count).is_none(), "{answer:#}");
            }
            offset = callers["page"]["nextOffset"].clone();
        }
        let mut expected = vec!["incoming_call"];
        expected.extend(["producerCalls"; 3]);
        expected.extend(["references"; 2]);
        assert_eq!(types, expected, "{detail}");
    }
}

/// #2088: a list that says that there are too many uses doesn't also warn of one it left out.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn too_many_uses_have_no_warning_of_one_left_out() {
    // SAFETY: as in the test above.
    unsafe { std::env::set_var("TRELLIS_TEST_SITE_LIMIT", "6") };
    let plain = FILES.iter().find(|(path, _)| *path == "ts/plain.js");
    let plain = format!("{}// edited\n", plain.unwrap().1);
    let checkout = imported("scip-typescript", Some(("ts/plain.js", &plain))).await;
    let mut session = checkout.session();
    // The edited file has one use, and the other file more than six.
    for (extra, too_many) in [(json!({"paths":["ts/plain.js"]}), false), (json!({}), true)] {
        let target = "ts/rates.ts::flat";
        let section = callers(&mut session, target, extra.clone());
        let header = &section["meta"]["uses"];
        assert_eq!(header["notListed"] == "tooMany", too_many, "{section:#}");
        // The calls can have the same warning, with a message of their own.
        let [_, full] = stale_warnings(&mut session, target, &extra);
        let left_out = full.iter().any(|warning| {
            let message = warning["message"].as_str().unwrap();
            message.contains("can't be listed")
        });
        assert_eq!(left_out, !too_many, "{full:?}");
    }
}

/// A page that its size ends exactly at the last row it asked for still says where to go on.
///
/// An answer cut by its size says so in more bytes than one that ends at its limit. So the last
/// row may fit with a limit of exactly that many rows, but not with a higher limit. Which of the
/// two happens depends on every byte of the answer, also on its folder's path. So the test makes
/// the answer longer in small steps, with the request's ID, until it has seen both.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_cut_by_size_at_its_last_row_gives_the_next_offset() {
    let checkout = mixed(60).await;
    let mut session = checkout.text_session();
    let lines = |answer: &Value| -> Vec<u64> {
        crate::explore_catalog::expanded_rows(section(answer, "callers"))
            .iter()
            .filter(|row| row["type"] == "use")
            .map(|row| row["row"]["line"].as_u64().unwrap())
            .collect()
    };
    let next = |answer: &Value| {
        section(answer, "callers")["page"]["nextOffset"]
            .as_u64()
            .unwrap()
    };
    let (mut cut, mut fitted) = (false, false);
    // The steps are shorter than what a cut adds, and together longer than a row.
    for length in (1..=640).step_by(16) {
        let mut ask = |arguments| session.explore_with_id(length, target_callers(arguments));
        let first = ask(json!({"limit":50}));
        let fits = next(&first);
        assert_eq!(first["truncationReason"], "response_bytes", "{first}");
        assert!((7..50).contains(&fits), "{fits}");
        // The row that didn't fit is the last one read.
        let last = ask(json!({"limit":fits + 1}));
        let shown = next(&last);
        if shown == fits {
            assert_eq!(last["truncationReason"], "response_bytes", "{last}");
            cut = true;
        } else {
            assert_eq!(shown, fits + 1, "{last}");
            assert_eq!(last["truncationReason"], "limit", "{last}");
            fitted = true;
        }
        let rows = section(&last, "callers")["rows"].as_array().unwrap().len();
        assert_eq!(rows as u64, shown);
        let following = ask(json!({"limit":1,"offset":shown,"expectedBasis":last["basis"]}));
        assert_eq!(lines(&following), [lines(&last).last().unwrap() + 1]);
        if cut && fitted {
            break;
        }
    }
    assert!(cut && fitted, "cut {cut}, fitted {fitted}");
}

/// #1972: the groups of a list of callers come in one order, also where a page ends by its size
/// between the producer calls and the unproven native calls, and `detail` can change there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_cut_between_producer_and_unproven_calls_continues_in_either_detail() {
    const CALLS: u64 = 30;
    const UNPROVEN: u64 = 12;
    let world =
        crate::graph_query_store::ReferenceCheckout::publish_mixed(CALLS as u16, UNPROVEN as usize);
    let root = world.identity.root.clone();
    let source = fs::read_to_string(root.join("src/lib.rs")).unwrap();
    let checkout = Checkout::published(world.temp, world.identity, world.topology).await;
    let mut session = checkout.text_session();
    // The lines of the source, from its first macro use: calls, references, the proven call,
    // two lines without a row, two uses and the unproven calls.
    let macros = 4;
    let proven = macros + CALLS + 2;
    let uses = proven + 3;
    let unproven = uses + 2;
    let of = |tag: &'static str, from: u64, count: u64| (from..from + count).map(move |l| (tag, l));
    let expected: Vec<(&str, u64)> = of("incoming_call", proven, 1)
        .chain(of("producerCalls", macros, CALLS))
        .chain(of("incoming_call", unproven, UNPROVEN))
        .chain(of("references", macros + CALLS, 2))
        .chain(of("use", uses, 2))
        .collect();
    let rows = |answer: &Value| -> Vec<(String, u64)> {
        crate::explore_catalog::typed_rows(section(answer, "callers"))
            .iter()
            .map(|row| {
                let line = row["row"]["line"].as_u64().unwrap_or_else(|| {
                    let start = row["row"]["range"]["start"].as_u64().unwrap() as usize;
                    source[..start].matches('\n').count() as u64 + 1
                });
                (row["type"].as_str().unwrap().to_owned(), line)
            })
            .collect()
    };
    let next = |answer: &Value| section(answer, "callers")["page"]["nextOffset"].as_u64();
    let basis = page(&mut session, json!({"limit":1}))["basis"].clone();
    // The answer repeats the request's ID, which is `id` long.
    let mut read_with = |id: usize, detail: &str, offset: u64, limit: u64| {
        let arguments =
            json!({"detail":detail,"offset":offset,"limit":limit,"expectedBasis":basis});
        session.explore_with_id(id, target_callers(arguments))
    };
    // A compact row names its caller, on whichever page the row is.
    let caller = |(tag, line): (&str, u64)| match (tag, line.checked_sub(unproven)) {
        ("incoming_call", Some(index)) => Some(format!("src/lib.rs::unproven_{index:03}")),
        ("incoming_call", None) => Some("src/lib.rs::caller".to_owned()),
        _ => None,
    };
    let assert_callers = |answer: &Value, offset: u64| {
        let listed = crate::explore_catalog::expanded_rows(section(answer, "callers"));
        for (row, expected) in listed.iter().zip(&expected[offset as usize..]) {
            if let Some(caller) = caller(*expected) {
                assert_eq!(row["row"]["callerLookupKey"], caller, "{answer}");
            }
        }
    };
    let boundary = 1 + CALLS;
    // Compact pages whose limit ends them at the border, and a full page whose size does. Where
    // that is depends on every byte of the answer, also on its folder's path: some page of 50
    // rows ends there with an ID of some length.
    let mut starts: Vec<_> = (0..boundary)
        .step_by(10)
        .map(|offset| {
            let first = read_with(1, "compact", offset, boundary - offset);
            (offset, first, "full")
        })
        .collect();
    let (offset, cut) = (1..=1280)
        .step_by(64)
        .flat_map(|id| (0..boundary).map(move |offset| (id, offset)))
        .map(|(id, offset)| (offset, read_with(id, "full", offset, 50)))
        .find(|(_, answer)| next(answer) == Some(boundary))
        .expect("a page that its size ends at the border");
    assert_eq!(cut["truncationReason"], "response_bytes", "{cut}");
    starts.push((offset, cut, "compact"));
    let mut read = |detail: &str, offset: u64, limit: u64| read_with(1, detail, offset, limit);
    for (start, first, then) in starts {
        let mut listed = rows(&first);
        if then == "full" {
            assert_callers(&first, start);
        }
        let mut cursor = next(&first);
        assert_eq!(cursor, Some(boundary), "{first}");
        while let Some(offset) = cursor {
            let answer = read(then, offset, 50);
            listed.extend(rows(&answer));
            if then == "compact" {
                assert_callers(&answer, offset);
            }
            cursor = next(&answer);
        }
        let listed: Vec<_> = listed.iter().map(|(tag, at)| (tag.as_str(), *at)).collect();
        assert_eq!(listed, expected[start as usize..], "{start} {then}");
    }
    // Pages of a few rows meet every border.
    for limit in [1, 3] {
        for detail in ["compact", "full"] {
            let mut listed = Vec::new();
            let mut cursor = Some(0);
            while let Some(offset) = cursor {
                let answer = read(detail, offset, limit);
                if detail == "compact" {
                    assert_callers(&answer, offset);
                }
                listed.extend(rows(&answer));
                cursor = next(&answer);
            }
            let listed: Vec<_> = listed.iter().map(|(tag, at)| (tag.as_str(), *at)).collect();
            assert_eq!(listed, expected, "{detail} {limit}");
        }
    }
}
