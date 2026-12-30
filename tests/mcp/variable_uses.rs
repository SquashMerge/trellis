#![cfg(feature = "test-support")]
//! #2059: `callers` lists the uses of a JavaScript or TypeScript variable, and says when its file
//! exports the result of a call it is passed to. The rows come from real scip-typescript output
//! (`tests/fixtures/variable_uses`).
use crate::explore_catalog::{Checkout, completeness};
use crate::explore_uses::{callers, imported_files, lines};
use serde_json::{Value, json};

macro_rules! workspace {
    ($($path:literal),* $(,)?) => {
        &[$(($path, include_str!(concat!("../fixtures/variable_uses/workspace/", $path)))),*]
    };
}
const FILES: &[(&str, &str)] = workspace![
    "shop/App.tsx",
    "shop/Page.tsx",
    "shop/View.tsx",
    "shop/declared.ts",
    "shop/held.ts",
    "shop/held_use.ts",
    "shop/kinds.ts",
    "shop/kinds_use.ts",
    "shop/plain.ts",
    "shop/plain_use.ts",
    "shop/replaced.ts",
    "shop/replaced_use.ts",
    "shop/twin.js",
    "shop/twin.ts",
    "shop/twin_js.js",
    "shop/twin_ts.ts",
    "shop/wrap.ts",
    "tsconfig.json",
];

const CAPTURED: (&[&str], &[u8]) = (
    &["javascript", "typescript"],
    include_bytes!("../fixtures/variable_uses/typescript.scip"),
);

async fn imported() -> Checkout {
    imported_files(FILES, "scip-typescript", CAPTURED, None).await
}

/// Each `use` row as its line and label, with its `bindingMatch`.
pub(crate) fn matches(section: &Value) -> Vec<String> {
    crate::explore_catalog::expanded_rows(section)
        .iter()
        .zip(lines(section))
        .filter(|(row, _)| row["type"] == "use")
        .map(|(row, line)| format!("{line} {}", row["row"]["bindingMatch"].as_str().unwrap()))
        .collect()
}

/// A constant that holds a function has the uses of a function, on every page and in either
/// detail, but for one: scip-typescript reports the shorthand `{ rate }` of an imported variable as
/// a use of nothing it knows.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_constant_has_the_uses_of_a_function() {
    let checkout = imported().await;
    let mut session = checkout.session();
    let mut both = Vec::new();
    for name in ["held", "plain"] {
        let target = format!("shop/{name}.ts::rate");
        let own = |line: String| line.replace(name, "own");
        let whole = callers(&mut session, &target, json!({}));
        let rows: Vec<_> = matches(&whole).into_iter().map(own).collect();
        assert_eq!(whole["meta"]["uses"]["total"], rows.len(), "{whole:#}");
        let full = callers(&mut session, &target, json!({"detail":"full"}));
        let note = &full["meta"]["native"]["incoming"]["uses"]["note"];
        assert!(
            note.as_str().unwrap().contains("this declaration"),
            "{note}"
        );
        let in_full: Vec<_> = full["rows"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["type"] == "use")
            .map(|row| row["row"]["bindingMatch"].clone())
            .collect();
        assert_eq!(in_full, vec![json!("boundHere"); rows.len()], "{full:#}");
        let mut paged = Vec::new();
        for offset in 0..whole["page"]["total"].as_u64().unwrap() {
            let page = callers(&mut session, &target, json!({"limit":1,"offset":offset}));
            paged.extend(matches(&page).into_iter().map(own));
        }
        assert_eq!(paged, rows);
        both.push(rows);
    }
    let shorthand = "shop/own_use.ts:4 reference boundHere".to_owned();
    assert_eq!(both[1].remove(3), shorthand);
    assert_eq!(both[0], both[1]);
    assert_eq!(
        both[0],
        [
            "shop/own.ts:2 reference boundHere",
            "shop/own_use.ts:3 reference boundHere",
            "shop/own_use.ts:3 reference boundHere",
            "shop/own_use.ts:9 reference boundHere",
            "shop/own_use.ts:12 call boundHere",
            "shop/own_use.ts:15 reference? boundHere",
            "shop/own_use.ts:1 import boundHere",
            "shop/own_use.ts:2 import boundHere",
            "shop/own_use.ts:2 import boundHere",
        ]
    );
}

/// Any variable has its uses. Only a constant whose whole value is a function has one body, and
/// where its file mentions `exports`, only for the uses that can't go through them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_use_of_another_variable_proves_no_body() {
    let checkout = imported().await;
    let mut session = checkout.session();
    let kinds = [
        "shop/kinds_use.ts:2 reference pointsHere",
        "shop/kinds_use.ts:1 import pointsHere",
    ];
    for (target, expected) in [
        ("shop/kinds.ts::wrapped", &kinds[..]),
        ("shop/kinds.ts::changing", &kinds),
        (
            "shop/kinds.ts::prices",
            &["shop/kinds.ts:5 reference pointsHere", kinds[0], kinds[1]],
        ),
        (
            "shop/kinds.ts::around::local",
            &["shop/kinds.ts:8 reference pointsHere"],
        ),
        (
            "shop/replaced.ts::late",
            &[
                "shop/replaced.ts:5 reference pointsHere",
                "shop/replaced_use.ts:2 reference pointsHere",
                "shop/replaced_use.ts:1 import pointsHere",
            ],
        ),
        (
            "shop/replaced.ts::kept",
            &[
                "shop/replaced.ts:4 reference boundHere",
                "shop/replaced.ts:5 reference boundHere",
                "shop/replaced_use.ts:2 reference pointsHere",
                "shop/replaced_use.ts:1 import pointsHere",
            ],
        ),
    ] {
        let section = callers(&mut session, target, json!({}));
        assert_eq!(matches(&section), expected, "{target}: {section:#}");
    }
}

/// The code of a constant that is only declared is elsewhere, also for a use in its own file.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_declared_constant_proves_no_body() {
    let checkout = imported().await;
    let section = callers(&mut checkout.session(), "shop/declared.ts::held", json!({}));
    assert_eq!(
        matches(&section),
        ["shop/declared.ts:3 reference pointsHere"],
        "{section:#}"
    );
}

/// `twin_js.js` names `twin.ts`, but may run `twin.js`, as #2005 says for its calls by name.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_javascript_use_past_a_javascript_twin_proves_no_body() {
    let checkout = imported().await;
    let mut session = checkout.session();
    for name in ["held", "plain"] {
        let section = callers(&mut session, &format!("shop/twin.ts::{name}"), json!({}));
        assert_eq!(
            matches(&section),
            [
                "shop/twin_js.js:2 call pointsHere",
                "shop/twin_ts.ts:2 call boundHere",
                "shop/twin_js.js:1 import pointsHere",
                "shop/twin_js.js:1 import pointsHere",
                "shop/twin_ts.ts:1 import boundHere",
                "shop/twin_ts.ts:1 import boundHere",
            ],
            "{name}: {section:#}"
        );
    }
    let section = callers(&mut session, "shop/twin.ts::Box::constructor", json!({}));
    assert_eq!(
        matches(&section),
        [
            "shop/twin_js.js:3 call pointsHere",
            "shop/twin_ts.ts:3 call boundHere",
        ],
        "{section:#}"
    );
}

/// `App.tsx` uses what `wrap(View)` gives, which the type checker doesn't follow back to `View`.
/// The reason needs only the text, and gives way to an empty search.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_list_says_that_its_file_exports_the_declaration_in_another_value() {
    let checkout = imported().await;
    let mut session = checkout.session();
    for target in ["shop/View.tsx::View", "shop/Page.tsx::Page"] {
        let section = callers(&mut session, target, json!({}));
        assert!(!lines(&section).iter().any(|line| line.contains("App")));
        let full = callers(&mut session, target, json!({"detail":"full"}));
        for section in [&section, &full] {
            let status = completeness(section);
            assert_eq!(status["status"], "listed", "{section:#}");
            assert_eq!(status["reasons"], json!(["exportNotFollowed"]));
        }
        let status = completeness(&full);
        assert_eq!(status["truncated"], false, "{status:#}");
        let note = status["note"].as_str().unwrap();
        assert!(note.contains("exports it in another value"), "{note}");
        let nowhere = callers(&mut session, target, json!({"paths":["tsconfig.json"]}));
        assert_eq!(
            completeness(&nowhere)["reasons"],
            json!(["noFileSelected"]),
            "{nowhere:#}"
        );
    }
    let section = callers(&mut session, "shop/held.ts::rate", json!({}));
    assert_eq!(completeness(&section)["status"], "complete", "{section:#}");
}

/// A component can be declared in the exported value itself, where its name stands only once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_component_declared_in_its_export_is_listed() {
    let memo = "export default memo(function View() {\n  return null;\n});\n";
    let plain = "export default function View() {\n  return null;\n}\n";
    let files = [("shop/Memo.jsx", memo), ("shop/Plain.jsx", plain)];
    let checkout = Checkout::with_files(&files).await;
    let mut session = checkout.session();
    for (path, reasons) in [
        ("Memo", json!(["exportNotFollowed"])),
        ("Plain", json!(null)),
    ] {
        let section = callers(&mut session, &format!("shop/{path}.jsx::View"), json!({}));
        let status = completeness(&section);
        let expected = if reasons.is_null() {
            "complete"
        } else {
            "listed"
        };
        assert_eq!(status["status"], expected, "{section:#}");
        assert_eq!(status["reasons"], reasons, "{section:#}");
    }
}

/// Before the type checker has run, the header says so. A variable of another language has no
/// header, as before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_evidence_a_variable_has_only_the_header() {
    let files = [FILES, &[("other.py", "rate = lambda amount: amount\n")]].concat();
    let checkout = Checkout::with_files(&files).await;
    let mut session = checkout.session();
    let section = callers(&mut session, "shop/View.tsx::View", json!({}));
    assert_eq!(section["meta"]["uses"]["total"], 0, "{section:#}");
    assert!(section["meta"]["uses"]["filesNotChecked"].is_u64());
    assert_eq!(
        completeness(&section)["reasons"],
        json!(["exportNotFollowed"])
    );
    let section = callers(&mut session, "other.py::rate", json!({}));
    assert!(section["meta"].get("uses").is_none(), "{section:#}");
}

/// An edit elsewhere leaves the uses in the list, by evidence that proves nothing now (#2046).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn after_an_edit_the_uses_stay_without_proof() {
    let edit = ("shop/App.tsx", "export const App = () => [];\n");
    let checkout = imported_files(FILES, "scip-typescript", CAPTURED, Some(edit)).await;
    let section = callers(&mut checkout.session(), "shop/held.ts::rate", json!({}));
    let uses = &section["meta"]["uses"];
    assert_eq!(uses["total"], 9, "{section:#}");
    assert_eq!(uses["notFresh"], uses["total"], "{section:#}");
    for row in matches(&section) {
        assert!(row.ends_with(" pointsHere"), "{row}");
    }
}
