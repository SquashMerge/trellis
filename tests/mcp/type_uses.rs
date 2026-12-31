#![cfg(feature = "test-support")]
//! #2116: `callers` lists the uses of every declaration but a closure, and calls the list of one
//! that isn't called like a function never `complete`. The rows come from real producer output (`tests/fixtures/type_uses`).
use crate::explore_catalog::{Checkout, completeness, reasons};
use crate::explore_uses::{callers, captured, imported_files, lines};
use crate::variable_uses::matches;
use serde_json::json;

macro_rules! workspace {
    ($($path:literal),* $(,)?) => {
        &[$(($path, include_str!(concat!("../fixtures/type_uses/workspace/", $path)))),*]
    };
}
const FILES: &[(&str, &str)] = workspace![
    "Cargo.toml",
    "py/order.py",
    "py/stock.py",
    "pyproject.toml",
    "src/lib.rs",
    "src/order.rs",
    "src/stock.rs",
    "ts/order.ts",
    "ts/stock.ts",
    "tsconfig.json",
];

/// Each target with its rows. Every use only points at the target, and a list that rests on
/// current evidence for every file is `listed`.
async fn assert_listed(
    producer: &str,
    captured: (&'static [&'static str], &[u8]),
    expected: &[(&str, &[&str])],
) {
    let files = if producer == "scip-java" {
        crate::explore_uses::FILES
    } else {
        FILES
    };
    let checkout = imported_files(files, producer, captured, None).await;
    let mut session = checkout.session();
    for (target, rows) in expected {
        for extra in [json!({}), json!({"detail":"full"})] {
            let section = callers(&mut session, target, extra);
            // Calls of a Java class's constructor aren't searched for (#2006).
            let (status, expected): (_, &[_]) = if producer == "scip-java" {
                ("gaps", &["constructorCalls", "unresolvedUses"])
            } else {
                ("listed", &["unresolvedUses"])
            };
            assert_eq!(completeness(&section)["status"], status, "{section:#}");
            assert_eq!(completeness(&section)["scope"], "callsAndUses");
            assert_eq!(reasons(&section), *expected, "{section:#}");
        }
        let section = callers(&mut session, target, json!({}));
        assert_eq!(lines(&section), *rows, "{target}: {section:#}");
        for row in matches(&section) {
            assert!(row.ends_with(" pointsHere"), "{target}: {row}");
        }
        let nowhere = callers(&mut session, target, json!({"paths":["tsconfig.json"]}));
        assert_eq!(reasons(&nowhere), ["noFileSelected"], "{nowhere:#}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rust_types_and_constants_have_uses() {
    assert_listed(
        "rust-analyzer",
        (&["rust"], include_bytes!("../fixtures/type_uses/rust.scip")),
        &[
            (
                "src/stock.rs::Item",
                &[
                    "src/order.rs:3 reference",
                    "src/order.rs:14 reference",
                    "src/order.rs:15 reference",
                    "src/stock.rs:11 reference",
                    "src/order.rs:1 import",
                ],
            ),
            (
                "src/stock.rs::Size",
                &[
                    "src/order.rs:8 reference",
                    "src/order.rs:10 reference",
                    "src/order.rs:11 reference",
                    "src/order.rs:1 import",
                ],
            ),
            (
                "src/stock.rs::Priced",
                &["src/order.rs:3 reference", "src/order.rs:1 import"],
            ),
            (
                "src/stock.rs::Stock",
                &["src/order.rs:8 reference", "src/order.rs:1 import"],
            ),
            ("src/stock.rs::shelf", &["src/order.rs:18 reference"]),
            (
                "src/stock.rs::LIMIT",
                &[
                    "src/order.rs:5 reference",
                    "src/order.rs:11 reference",
                    "src/order.rs:1 import",
                ],
            ),
        ],
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn typescript_types_have_uses() {
    assert_listed(
        "scip-typescript",
        (
            &["javascript", "typescript"],
            include_bytes!("../fixtures/type_uses/typescript.scip"),
        ),
        &[
            (
                "ts/stock.ts::Item",
                &[
                    "ts/order.ts:6 reference",
                    "ts/stock.ts:4 reference",
                    "ts/stock.ts:12 reference",
                    "ts/order.ts:1 import",
                ],
            ),
            (
                "ts/stock.ts::Size",
                &[
                    "ts/order.ts:3 reference",
                    "ts/order.ts:4 reference",
                    "ts/order.ts:1 import",
                ],
            ),
            (
                "ts/stock.ts::Box",
                &[
                    "ts/order.ts:7 native",
                    "ts/order.ts:6 reference",
                    "ts/order.ts:1 import",
                ],
            ),
            (
                "ts/stock.ts::LIMIT",
                &[
                    "ts/order.ts:4 reference",
                    "ts/stock.ts:12 reference",
                    "ts/order.ts:1 import",
                ],
            ),
        ],
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn python_classes_and_constants_have_uses() {
    assert_listed(
        "pyrefly",
        (
            &["python"],
            include_bytes!("../fixtures/type_uses/python.scip"),
        ),
        &[
            (
                "py/stock.py::Item",
                &[
                    "py/order.py:9 native",
                    "py/order.py:4 reference",
                    "py/order.py:8 reference",
                    "py/order.py:1 import",
                ],
            ),
            (
                "py/stock.py::LIMIT",
                &["py/order.py:5 reference", "py/order.py:1 import"],
            ),
        ],
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_classes_have_uses() {
    assert_listed(
        "scip-java",
        captured("scip-java"),
        &[(
            "java/shop/Rates.java::Rates",
            &[
                "java/shop/Table.java:9 reference",
                "java/shop/Table.java:15 reference",
                "java/shop/Table.java:16 reference",
                "java/shop/Table.java:20 reference",
                "java/shop/Table.java:24 reference",
            ],
        )],
    )
    .await;
}

/// A constant that holds a function is called like one, so its list can still be `complete`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_constant_that_holds_a_function_stays_about_its_calls() {
    let captured: (&[&str], &[u8]) = (
        &["javascript", "typescript"],
        include_bytes!("../fixtures/type_uses/typescript.scip"),
    );
    let checkout = imported_files(FILES, "scip-typescript", captured, None).await;
    let section = callers(&mut checkout.session(), "ts/stock.ts::priced", json!({}));
    assert_eq!(completeness(&section)["status"], "complete", "{section:#}");
    assert_eq!(completeness(&section)["scope"], "nativeCalls");
}

/// Without evidence no use is known, so the list has a gap and says in how many files.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_evidence_the_list_has_a_gap() {
    let checkout = Checkout::with_files(FILES).await;
    let mut session = checkout.session();
    for (target, files) in [("src/stock.rs::Item", 3), ("ts/stock.ts::LIMIT", 2)] {
        let section = callers(&mut session, target, json!({}));
        assert_eq!(completeness(&section)["status"], "gaps", "{section:#}");
        assert_eq!(reasons(&section), ["usesNotChecked"], "{section:#}");
        assert_eq!(section["meta"]["uses"]["filesNotChecked"], files);
    }
}

/// The syntax ID of the declaration that the use of `target` at `line` of `path` is in.
fn user_of(
    session: &mut crate::explore_catalog::Session,
    target: &str,
    (path, line): (&str, u64),
) -> String {
    let section = callers(session, target, json!({"detail":"full"}));
    crate::explore_catalog::expanded_rows(&section)
        .iter()
        .map(|row| &row["row"])
        .find(|row| row["document"]["path"] == path && row["lines"]["start"] == line)
        .and_then(|row| row["ownerSyntaxId"].as_str())
        .unwrap_or_else(|| panic!("{path}:{line}: {section:#}"))
        .into()
}

/// A file's module and an `impl` block have no name to search calls by, but the list still says
/// that it speaks for the uses.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_declaration_without_a_name_is_never_complete() {
    let captured: (&[&str], &[u8]) = (&["rust"], include_bytes!("../fixtures/type_uses/rust.scip"));
    let checkout = imported_files(FILES, "rust-analyzer", captured, None).await;
    let mut session = checkout.session();
    let module = user_of(&mut session, "src/stock.rs::Item", ("src/order.rs", 1));
    let block = user_of(&mut session, "src/stock.rs::Priced", ("src/order.rs", 3));
    assert_ne!(module, block);
    let none: &[&str] = &[];
    for (target, rows) in [(module, &["src/lib.rs:1 reference"][..]), (block, none)] {
        let section = callers(&mut session, &target, json!({}));
        assert_eq!(completeness(&section)["status"], "listed", "{section:#}");
        assert_eq!(completeness(&section)["scope"], "callsAndUses");
        assert_eq!(reasons(&section), ["unresolvedUses"], "{section:#}");
        assert_eq!(lines(&section), rows, "{section:#}");
    }
}

/// A getter or a setter runs without a call, so its list is never `complete`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_getter_or_setter_is_never_complete() {
    let captured: (&[&str], &[u8]) = (
        &["javascript", "typescript"],
        include_bytes!("../fixtures/type_uses/typescript.scip"),
    );
    let checkout = imported_files(FILES, "scip-typescript", captured, None).await;
    let mut session = checkout.session();
    // `get depth` and `set depth` each use `kept`.
    let mut seen = std::collections::BTreeSet::new();
    for line in [16, 19] {
        let method = user_of(
            &mut session,
            "ts/stock.ts::Shelf::kept",
            ("ts/stock.ts", line),
        );
        let section = callers(&mut session, &method, json!({}));
        assert_eq!(completeness(&section)["status"], "listed", "{section:#}");
        assert_eq!(completeness(&section)["scope"], "callsAndUses");
        assert_eq!(reasons(&section), ["unresolvedUses"], "{section:#}");
        assert!(seen.insert(method), "{line}");
    }
}

/// After an edit to the target's file, its uses are by evidence that isn't current.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_use_that_is_not_fresh_leaves_a_gap() {
    let captured: (&[&str], &[u8]) = (&["rust"], include_bytes!("../fixtures/type_uses/rust.scip"));
    let text = format!(
        "{}// Later.\n",
        include_str!("../fixtures/type_uses/workspace/src/stock.rs")
    );
    let edit = Some(("src/stock.rs", text.as_str()));
    let checkout = imported_files(FILES, "rust-analyzer", captured, edit).await;
    let mut session = checkout.session();
    // `paths` leave out the edited file, which has no evidence now.
    let only = json!({"paths":["src/order.rs"]});
    let section = callers(&mut session, "src/stock.rs::Item", only);
    let uses = &section["meta"]["uses"];
    assert_eq!(uses["notFresh"], uses["total"], "{section:#}");
    assert!(uses.get("filesNotChecked").is_none(), "{section:#}");
    assert_eq!(completeness(&section)["status"], "gaps", "{section:#}");
    assert_eq!(reasons(&section), ["usesNotChecked"], "{section:#}");
}
