#![cfg(feature = "test-support")]
//! #2060: `.jsx` files are searched as JavaScript. The rows come from real scip-typescript output
//! (`tests/fixtures/callers_jsx`).
use crate::explore_catalog::completeness;
use crate::explore_uses::{callers, imported_files, imported_store, lines};
use crate::variable_uses::matches;
use protobuf::Message;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use trellis::{behavior::SequenceStep, graph_query::BoundaryReason};

macro_rules! workspace {
    ($($path:literal),* $(,)?) => {
        &[$(($path, include_str!(concat!("../fixtures/callers_jsx/workspace/", $path)))),*]
    };
}
const FILES: &[(&str, &str)] = workspace![
    "app/from_ts.tsx",
    "app/page.jsx",
    "app/panel.jsx",
    "app/panel.tsx",
    "app/part.jsx",
    "app/part.ts",
    "app/renamed_js.jsx",
    "app/renamed_ts.tsx",
    "app/to_twins_js.jsx",
    "app/to_twins_ts.tsx",
    "app/track.ts",
    "app/view.jsx",
    "app/whole.js",
    "app/whole.jsx",
    "app/whole.tsx",
    "package.json",
    "tsconfig.json",
];
const LANGUAGES: &[&str] = &["javascript", "typescript"];
const SCIP: &[u8] = include_bytes!("../fixtures/callers_jsx/typescript.scip");

/// The rows of `target`'s callers, and the status with its proved and unproven calls.
async fn found(target: &str, scip: &[u8]) -> (Vec<String>, Value, Value) {
    let checkout = imported_files(FILES, "scip-typescript", (LANGUAGES, scip), None).await;
    let mut session = checkout.session();
    let section = callers(&mut session, target, json!({}));
    let status = completeness(&section);
    let status = json!([
        status["status"],
        status["boundSites"],
        status["unprovenSites"]
    ]);
    let uses = section["meta"]["uses"].clone();
    (lines(&section), status, uses)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_in_a_jsx_file_is_a_proved_call() {
    let (rows, status, _) = found("app/track.ts::track", SCIP).await;
    assert_eq!(rows, ["app/view.jsx:3 native", "app/view.jsx:1 import"]);
    assert_eq!(status, json!(["complete", 1, 0]));
}

/// A component in a `.jsx` file is used as an element, as one in a `.tsx` file is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_jsx_components_callers_list_its_elements() {
    let (rows, status, _) = found("app/view.jsx::View", SCIP).await;
    assert_eq!(
        rows,
        [
            "app/from_ts.tsx:3 native",
            "app/page.jsx:3 reference?",
            "app/from_ts.tsx:1 import",
            "app/page.jsx:1 import",
        ]
    );
    assert_eq!(status, json!(["complete", 1, 0]));
}

/// Without `allowJs` the producer gives a `.jsx` file no evidence.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_in_a_jsx_file_without_evidence_is_unproven() {
    let mut index = scip::types::Index::parse_from_bytes(SCIP).unwrap();
    index
        .documents
        .retain(|document| !document.relative_path.ends_with(".jsx"));
    let (rows, status, uses) = found("app/track.ts::track", &index.write_to_bytes().unwrap()).await;
    assert_eq!(rows, ["app/view.jsx:3 native"]);
    assert_eq!(status, json!(["listed", 0, 1]));
    // The seven `.jsx` files and `whole.js`.
    assert_eq!(uses["filesNotChecked"], 8, "{uses}");
}

/// With a `.jsx` file beside a TypeScript one, a JavaScript call may run the `.jsx` file, though
/// the type checker names the TypeScript one, even for an import of `./part.jsx`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_javascript_call_past_a_jsx_file_proves_nothing() {
    for (name, line, typescript, javascript) in [
        ("part", 5, "part.ts", &["part.jsx"][..]),
        ("panel", 6, "panel.tsx", &["panel.jsx"]),
        ("whole", 7, "whole.tsx", &["whole.js", "whole.jsx"]),
    ] {
        let [js, ts] = ["js.jsx", "ts.tsx"].map(|end| format!("app/to_twins_{end}:{line} native"));
        let calls = |rows: Vec<String>| -> BTreeSet<String> {
            rows.into_iter()
                .filter(|row| row.ends_with(" native"))
                .collect()
        };
        let (rows, status, _) = found(&format!("app/{typescript}::{name}"), SCIP).await;
        assert_eq!(
            calls(rows),
            BTreeSet::from([js.clone(), ts]),
            "{typescript}"
        );
        assert_eq!(status, json!(["listed", 1, 1]), "{typescript}");
        for path in javascript {
            let (rows, status, _) = found(&format!("app/{path}::{name}"), SCIP).await;
            assert_eq!(calls(rows), BTreeSet::from([js.clone()]), "{path}");
            assert_eq!(status, json!(["listed", 0, 1]), "{path}");
        }
    }
}

/// The same holds for every other use in a JavaScript file (#2059): an import, a call by another
/// name and an element. In a TypeScript file they are proved.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_javascript_use_past_a_jsx_file_proves_nothing() {
    let checkout = imported_files(FILES, "scip-typescript", (LANGUAGES, SCIP), None).await;
    let mut session = checkout.session();
    let mut uses = |target: &str| -> BTreeSet<String> {
        let section = callers(&mut session, target, json!({}));
        matches(&section).into_iter().collect()
    };
    let expected = |places: &[&str]| -> BTreeSet<String> {
        [("js.jsx", "pointsHere"), ("ts.tsx", "boundHere")]
            .into_iter()
            .flat_map(|(end, how)| {
                let row = move |place: &&str| format!("app/{} {how}", place.replace("*", end));
                places.iter().map(row)
            })
            .collect()
    };
    assert_eq!(
        uses("app/panel.tsx::panel"),
        expected(&[
            "to_twins_*:1 import",
            "renamed_*:1 import",
            "renamed_*:2 call",
            "renamed_*:3 reference?",
        ])
    );
    assert_eq!(
        uses("app/part.ts::part"),
        expected(&["to_twins_*:2 import"])
    );
    assert_eq!(
        uses("app/whole.tsx::whole"),
        expected(&["to_twins_*:3 import"])
    );
}

fn calls(steps: &[SequenceStep]) -> Vec<&SequenceStep> {
    steps
        .iter()
        .flat_map(|step| {
            step.call_id
                .iter()
                .map(move |_| step)
                .chain(calls(&step.children))
                .chain(calls(&step.alternate))
        })
        .collect()
}

/// A `.jsx` file that is added beside a TypeScript one takes the proof of JavaScript calls away
/// with the source update that adds it. Calls from TypeScript go on.
#[test]
fn a_new_jsx_file_stops_sequence_at_once() {
    let without: Vec<_> = FILES
        .iter()
        .copied()
        .filter(|(path, _)| {
            ![
                "app/part.jsx",
                "app/panel.jsx",
                "app/whole.js",
                "app/whole.jsx",
            ]
            .contains(path)
        })
        .collect();
    for (edit, stops) in [
        (("app/other.jsx", "export const other = 1;\n"), false),
        (("app/part.jsx", "export const other = 1;\n"), true),
        (("app/panel.jsx", "export const other = 1;\n"), true),
    ] {
        let evidence = (LANGUAGES, SCIP);
        let (_temp, _, _, store) =
            imported_store(&without, "scip-typescript", evidence, Some(edit));
        let graph = store.graph().unwrap();
        let pin = store.index_baseline().unwrap();
        for (path, stops) in [
            ("app/to_twins_js.jsx", stops),
            ("app/to_twins_ts.tsx", false),
        ] {
            let mut nodes = graph.nodes.iter();
            let seed = nodes.find(|node| node.path == path && node.name == "called");
            let sequence = store.sequence_at(&seed.unwrap().id, pin, false);
            let sequence = sequence.unwrap().unwrap();
            let steps = calls(&sequence.steps);
            assert_eq!(steps.len(), 3, "{path}");
            for step in steps {
                assert_eq!(step.target.is_none(), stops, "{edit:?} {path}: {step:#?}");
                let reason = step.call_evidence.as_ref().map(|call| call.boundary_reason);
                let expected = if stops {
                    BoundaryReason::CatchingUp
                } else {
                    BoundaryReason::None
                };
                assert_eq!(reason, Some(expected), "{edit:?} {path}");
            }
        }
    }
}
