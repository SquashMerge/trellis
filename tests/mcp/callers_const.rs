#![cfg(feature = "test-support")]
//! #2016: what the answers say about a call to a `const` that holds a function. The bindings
//! come from real scip-typescript output (`tests/fixtures/callers_const`).
use crate::callees::{callees, declared};
use crate::explore_catalog::{Checkout, completeness};
use crate::explore_uses::{callers, imported_files, imported_store, stale_warnings};
use crate::graph_fixtures::{PRODUCER, Publisher, Spec, bind, syntax_id};
use serde_json::{Value, json};
use trellis::{behavior::SequenceStep, model::ViewQuery, semantic_evidence::Language};

macro_rules! workspace {
    ($($path:literal),* $(,)?; as_text: $($text:literal),* $(,)?) => {
        &[
            $(($path, include_str!(concat!("../fixtures/callers_const/workspace/", $path))),)*
            $(($text, include_str!(concat!("../fixtures/callers_const/workspace/", $text, ".txt"))),)*
        ]
    };
}
const FILES: &[(&str, &str)] = workspace![
    "app/common.js",
    "app/from_broken.ts",
    "app/from_common.js",
    "app/from_js.js",
    "app/from_replaced.ts",
    "app/from_ts.ts",
    "app/leaf.ts",
    "app/lib.ts",
    "app/lib_js.js",
    "app/replaced.ts",
    "app/same_name.ts",
    "app/script_one_js.js",
    "app/script_one_jsx.js",
    "app/script_one_name.js",
    "app/script_one_ts.ts",
    "app/script_only.ts",
    "app/script_reader.ts",
    "app/script_two_js.js",
    "app/script_two_jsx.js",
    "app/script_two_name.js",
    "app/script_two_ts.ts",
    "package.json",
    "tsconfig.json";
    as_text: "app/broken.ts",
];
const CAPTURED: (&[&str], &[u8]) = (
    &["javascript", "typescript"],
    include_bytes!("../fixtures/callers_const/typescript.scip"),
);

async fn imported_with(more: &[(&str, &str)], edit: Option<(&str, &str)>) -> Checkout {
    imported_files(&[FILES, more].concat(), "scip-typescript", CAPTURED, edit).await
}

/// The status of `target`'s callers, with its calls proved here and proved to go elsewhere.
fn counted(checkout: &Checkout, target: &str) -> Value {
    let full = callers(&mut checkout.session(), target, json!({"detail":"full"}));
    let status = completeness(&full);
    json!([
        status["status"],
        status["boundSites"],
        // Left out of the answer when there are none.
        full["meta"]["native"]["incoming"]["boundElsewhereOmitted"]
            .as_u64()
            .unwrap_or(0),
    ])
}

/// A proved call counts for its `const` and is left out for another one of the same name. A call
/// by another name isn't listed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn callers_counts_proved_calls_of_a_const() {
    let checkout = imported_with(&[], None).await;
    for (target, expected) in [
        ("app/lib.ts::typed", json!(["complete", 2, 0])),
        ("app/lib.ts::listed", json!(["complete", 2, 1])),
        ("app/replaced.ts::listed", json!(["complete", 1, 2])),
        ("app/lib_js.js::arrowJs", json!(["complete", 2, 0])),
        // `lib.arrow()` is a member call.
        ("app/lib.ts::arrow", json!(["listed", 6, 1])),
        ("app/lib.ts::loose", json!(["listed", 0, 0])),
        // Its file mentions the exports object.
        ("app/replaced.ts::direct", json!(["listed", 0, 0])),
    ] {
        assert_eq!(counted(&checkout, target), expected, "{target}");
    }
    // Its list stays about its calls (#2116), also in a file that exports nothing or names the
    // exports object.
    for target in [
        "app/lib.ts::typed",
        "app/script_only.ts::only_script",
        "app/common.js::plain",
        "app/replaced.ts::direct",
    ] {
        let section = callers(&mut checkout.session(), target, json!({}));
        assert_eq!(completeness(&section)["scope"], "nativeCalls", "{target}");
    }
}

/// An edit that makes it a `let` leaves its callers unproven, and `complete` goes with that. The
/// list of a `let` also speaks for uses (#2116), and the edited file has no current evidence.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn callers_of_a_const_that_became_a_let_are_unproven() {
    let lib = include_str!("../fixtures/callers_const/workspace/app/lib.ts");
    let edited = lib.replace("export const typed", "export let typed");
    assert_ne!(edited, lib);
    let checkout = imported_with(&[], Some(("app/lib.ts", &edited))).await;
    for (target, status) in [
        ("app/lib.ts::typed", "gaps"),
        ("app/lib.ts::listed", "listed"),
    ] {
        let counts = counted(&checkout, target);
        assert_eq!(counts[0], status, "{target}");
        assert_eq!(counts[1], 0, "{target}");
    }
}

/// `trellis query` shows the `const` and doesn't go on into its closure, whose calls are the
/// callees of the `const`. Sequence shows the `const` in its file's column and doesn't expand it.
#[test]
fn query_stops_at_a_const_whose_callees_are_its_closures_calls() {
    let (_temp, _, _, store) = imported_store(FILES, "scip-typescript", CAPTURED, None);
    let graph = store.graph().unwrap();
    let id = |path: &str, name: &str| {
        let node = graph
            .nodes
            .iter()
            .find(|node| node.path == path && node.name == name);
        node.unwrap().id.clone()
    };
    let called = id("app/from_ts.ts", "called");
    let query: ViewQuery =
        serde_json::from_value(json!({"seed":called,"depth":5,"maxNodes":60})).unwrap();
    let view = store.query_view(&query).unwrap().unwrap();
    let shown = |id: &str| view.nodes.iter().any(|node| node.id == id);
    assert!(shown(&id("app/lib.ts", "arrow")));
    assert!(!shown(&id("app/lib.ts", "loose")));
    // Only closures call it.
    assert!(!shown(&id("app/leaf.ts", "leaf")));

    let pin = store.index_baseline().unwrap();
    let callees = callees(&store, pin, None, &id("app/lib.ts", "arrow")).unwrap();
    let to_leaf = callees.named("leaf");
    let [(_, Some(bound))] = &to_leaf[..] else {
        panic!("one bound call of leaf");
    };
    let leaf = id("app/leaf.ts", "leaf");
    assert_eq!(declared(bound), Some((leaf.as_str(), "app/leaf.ts")));
    let sequence = store.sequence_at(&called, pin, false).unwrap().unwrap();
    let lane = |name: &str| {
        let id = id("app/lib.ts", name);
        sequence.participants.iter().find(move |lane| lane.id == id)
    };
    let arrow = lane("arrow").unwrap();
    assert_eq!(arrow.label, "arrow");
    assert_eq!(arrow.column.as_ref().unwrap().label, "lib.ts");
    assert!(lane("loose").is_none());
    let to_arrow: Vec<&SequenceStep> = sequence
        .steps
        .iter()
        .filter(|step| step.target.as_ref() == Some(&arrow.id))
        .collect();
    assert!(!to_arrow.is_empty());
    assert!(to_arrow.iter().all(|step| step.children.is_empty()));
}

/// The same for a closure inside an ordinary function.
#[test]
fn query_stops_at_a_function_whose_callees_include_its_closures_calls() {
    let mut spec = Spec::new(&[(
        "a.ts",
        "function leaf() {}\nfunction each(run: () => void) {}\n\
         function holder() { each(() => leaf()); }\nfunction start() { holder(); }\n",
    )]);
    spec.languages = vec![Language::Typescript];
    spec.bindings = vec![
        bind("holder", 0, "each"),
        bind("anonymous#0", 0, "leaf"),
        bind("start", 0, "holder"),
    ];
    let (state, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut publisher = Publisher::open(state.path(), root.path());
    let pin = publisher.publish(&spec);
    let id = |name: &str| syntax_id(publisher.native(), name);
    let query: ViewQuery =
        serde_json::from_value(json!({"seed":id("start"),"depth":5,"maxNodes":60})).unwrap();
    let view = publisher.store.query_view(&query).unwrap().unwrap();
    let shown: Vec<_> = view.nodes.iter().map(|node| node.id.clone()).collect();
    assert_eq!(shown, [id("start"), id("holder"), id("each")]);
    let callees = callees(&publisher.store, pin, Some(PRODUCER), &id("holder")).unwrap();
    let to_leaf = callees.named("leaf");
    let [(_, Some(bound))] = &to_leaf[..] else {
        panic!("one bound call of leaf");
    };
    assert_eq!(declared(bound), Some((id("leaf").as_str(), "a.ts")));
}

/// `rules check` finds a proved call to a `const`, and can't say for one that isn't proved.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rule_finds_a_call_of_a_const() {
    let cases = [
        ("app/from_ts.ts", "app/lib.ts", "arrow", "deviates"),
        ("app/from_js.js", "app/lib.ts", "arrow", "deviates"),
        ("app/from_ts.ts", "app/lib.ts", "loose", "unknown"),
        (
            "app/from_replaced.ts",
            "app/replaced.ts",
            "direct",
            "unknown",
        ),
    ];
    let mut rules = String::from("version=1\n");
    for (index, (from, to, name, _)) in cases.iter().enumerate() {
        rules += &format!(
            "[roles.from{index}]\nselect={{paths=['{from}'],name='called'}}\n\
             [roles.to{index}]\nselect={{paths=['{to}'],name='{name}'}}\n\
             [[rules]]\nid='rule{index}'\nfor_each='from{index}'\nforbid=[{{calls='to{index}'}}]\n"
        );
    }
    let checkout = imported_with(&[(".trellis/rules.toml", &rules)], None).await;
    let check = checkout.whole("check", json!({})).await;
    for (index, (from, _, name, expected)) in cases.into_iter().enumerate() {
        let found: Vec<_> = check["instances"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["rule"] == format!("rule{index}"))
            .map(|row| row["status"].as_str().unwrap())
            .collect();
        assert_eq!(found, [expected], "{from} calls {name}");
    }
}

/// #2088: a call that the callers by name list is found again in the edited text, so it is never
/// left out. Another use beside such a call is, here a re-export.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_by_name_is_not_left_out_after_an_edit() {
    for (path, name, warned) in [
        ("app/same_name.ts", "arrow", false),
        ("app/replaced.ts", "listed", true),
    ] {
        let text = FILES.iter().find(|(known, _)| *known == path).unwrap().1;
        let text = format!("{text}// edited\n");
        let checkout = imported_with(&[], Some((path, &text))).await;
        let mut session = checkout.session();
        let (target, only) = (format!("{path}::{name}"), json!({"paths":[path]}));
        let after = callers(&mut session, &target, only.clone());
        assert_eq!(after["page"]["total"], 1, "{after:#}");
        assert_eq!(after["meta"]["uses"]["total"], 0, "{after:#}");
        for warnings in stale_warnings(&mut session, &target, &only) {
            assert_eq!(
                warnings.len(),
                usize::from(warned),
                "{target}: {warnings:?}"
            );
        }
    }
}
