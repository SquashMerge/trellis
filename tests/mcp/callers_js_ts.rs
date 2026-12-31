#![cfg(feature = "test-support")]
//! #2005: `callers` searches JavaScript and TypeScript as one language. The rows come from real
//! scip-typescript output (`tests/fixtures/callers_js_ts`).
use crate::explore_catalog::{Checkout, completeness, section, success};
use crate::explore_uses::{callers, imported_files, imported_store, index_edit, lines};
use serde_json::{Value, json};
use std::sync::{Arc, atomic::AtomicBool};
use trellis::{behavior::SequenceStep, graph_query::BoundaryReason, model::ViewQuery};

macro_rules! workspace {
    ($($path:literal),* $(,)?; as_text: $($text:literal),* $(,)?) => {
        &[
            $(($path, include_str!(concat!("../fixtures/callers_js_ts/workspace/", $path))),)*
            $(($text, include_str!(concat!("../fixtures/callers_js_ts/workspace/", $text, ".txt"))),)*
        ]
    };
}
const FILES: &[(&str, &str)] = workspace![
    "app/ambient.ts",
    "app/chain_js.js",
    "app/chain_ts.ts",
    "app/elsewhere_js.js",
    "app/elsewhere_ts.ts",
    "app/from_js.js",
    "app/from_ts.ts",
    "app/inner_ts.ts",
    "app/near_js.js",
    "app/near_ts.ts",
    "app/other_js.js",
    "app/other_ts.ts",
    "app/own_js.js",
    "app/own_ts.ts",
    "app/package.json",
    "app/to_ambient_js.js",
    "app/to_ambient_ts.ts",
    "app/to_twin_js.js",
    "app/to_twin_ts.ts",
    "app/to_typed_js.js",
    "app/to_typed_ts.ts",
    "app/twin.js",
    "app/twin.ts",
    "app/typed.d.ts",
    "app/typed.js",
    "package.json",
    "pkg/far_js.js",
    "pkg/far_ts.ts",
    "pkg/package.json",
    "tsconfig.json";
    as_text: "app/broken.js", "app/deep_js.js", "app/deep_ts.ts",
];

const CAPTURED: (&[&str], &[u8]) = (
    &["javascript", "typescript"],
    include_bytes!("../fixtures/callers_js_ts/typescript.scip"),
);

async fn imported() -> Checkout {
    imported_with(&[]).await
}

/// The workspace with `more` files, and its captured evidence.
async fn imported_with(more: &[(&str, &str)]) -> Checkout {
    imported_files(&[FILES, more].concat(), "scip-typescript", CAPTURED, None).await
}

/// The rows that are calls, and the status with its counts.
async fn assert_calls(target: &str, calls: &[&str], expected: Value) {
    let checkout = imported().await;
    let mut session = checkout.session();
    let compact = callers(&mut session, target, json!({}));
    let listed: Vec<_> = lines(&compact)
        .into_iter()
        .filter(|row| row.ends_with(" native") || row.ends_with(" call"))
        .collect();
    assert_eq!(listed, calls, "{compact:#}");
    let full = callers(&mut session, target, json!({"detail":"full"}));
    for section in [&compact, &full] {
        let status = completeness(section);
        let found = json!([
            status["status"],
            status["boundSites"],
            status["unprovenSites"]
        ]);
        assert_eq!(found, expected, "{target}: {section:#}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unproven_call_from_javascript_to_typescript_is_listed() {
    assert_calls(
        "pkg/far_ts.ts::farTs",
        &["app/from_js.js:13 native"],
        json!(["listed", 0, 1]),
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unproven_call_from_typescript_to_javascript_is_listed() {
    assert_calls(
        "pkg/far_js.js::farJs",
        &["app/from_ts.ts:13 native"],
        json!(["listed", 0, 1]),
    )
    .await;
}

/// The class can also be used without a call (#2116), and some files have no evidence about that.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn new_in_javascript_is_a_call_of_the_typescript_class() {
    assert_calls(
        "app/near_ts.ts::NearTs",
        &["app/from_js.js:7 native", "app/from_js.js:10 native"],
        json!(["gaps", 2, 0]),
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn new_in_typescript_is_a_call_of_the_javascript_class() {
    assert_calls(
        "app/near_js.js::NearJs",
        &["app/from_ts.ts:7 native", "app/from_ts.ts:10 native"],
        json!(["gaps", 2, 0]),
    )
    .await;
}

/// A resolved call is proved as within one language: it is listed once, as a call by name, and
/// the call of another function of the same name is left out.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resolved_calls_into_the_other_language_are_proved() {
    let checkout = imported().await;
    let mut session = checkout.session();
    for (target, calls) in [
        (
            "app/near_ts.ts::nearTs",
            ["app/from_js.js:4 native", "app/own_ts.ts:3 native"],
        ),
        (
            "app/near_js.js::nearJs",
            ["app/from_ts.ts:4 native", "app/own_js.js:3 native"],
        ),
    ] {
        assert_calls(target, &calls, json!(["complete", 2, 0])).await;
        let full = callers(&mut session, target, json!({"detail":"full"}));
        let incoming = &full["meta"]["native"]["incoming"];
        assert_eq!(
            incoming["bindingMatches"],
            json!({"boundHere":2,"noTarget":0,"pointsElsewhere":0,"pointsHere":0}),
            "{full:#}"
        );
        assert_eq!(incoming["boundElsewhereOmitted"], 1, "{full:#}");
        assert_eq!(incoming["match"]["sameNameDeclarations"], 2, "{full:#}");
        for scope in incoming["scopeCoverage"].as_array().unwrap() {
            let selected = match scope["language"].as_str().unwrap() {
                "javascript" => 14,
                "typescript" => 15,
                _ => 0,
            };
            assert_eq!(scope["coverage"]["selected"], selected, "{full:#}");
        }
    }
}

/// The type checker resolves `new` to the constructor written in the class. That is a call of
/// the class, in its own language and from the other one. `new` of a class with the same name
/// is left out, and a class that inherits its constructor counts for itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn new_of_a_class_with_its_own_constructor_is_a_call_of_the_class() {
    for (target, calls) in [
        (
            "app/near_ts.ts::BoxTs",
            &["app/from_js.js:16 native", "app/own_ts.ts:7 native"][..],
        ),
        (
            "app/near_js.js::BoxJs",
            &["app/from_ts.ts:16 native", "app/own_js.js:7 native"],
        ),
        ("app/own_ts.ts::SubTs", &["app/own_ts.ts:10 native"]),
        ("app/own_js.js::SubJs", &["app/own_js.js:10 native"]),
    ] {
        assert_calls(target, calls, json!(["gaps", calls.len(), 0])).await;
    }
}

/// The type checker resolves a call to the `.d.ts` file that describes a JavaScript file. That
/// declaration has no body, so it proves neither that nor another target.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_target_in_a_declaration_file_proves_nothing() {
    for file in ["app/typed.js", "app/typed.d.ts"] {
        for (name, line, status) in [("typed", 3, "listed"), ("Typed", 6, "gaps")] {
            let calls = ["js.js", "ts.ts"].map(|end| format!("app/to_typed_{end}:{line} native"));
            assert_calls(
                &format!("{file}::{name}"),
                &calls.each_ref().map(String::as_str),
                json!([status, 0, 2]),
            )
            .await;
        }
    }
}

/// A function or class that TypeScript code only declares has its body elsewhere.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_target_without_a_body_proves_nothing() {
    for (name, line, status) in [
        ("ambient", 3, "listed"),
        ("Ambient", 6, "gaps"),
        ("Commented", 9, "gaps"),
        ("Space::Nested", 9, "gaps"),
        ("Everywhere", 9, "gaps"),
    ] {
        let calls = ["js.js", "ts.ts"].map(|end| format!("app/to_ambient_{end}:{line} native"));
        assert_calls(
            &format!("app/ambient.ts::{name}"),
            &calls.each_ref().map(String::as_str),
            json!([status, 0, 2]),
        )
        .await;
    }
}

/// With `twin.js` beside `twin.ts`, a JavaScript call runs `twin.js`, though the type checker
/// names `twin.ts`. For a TypeScript call, `twin.ts` is the source and `twin.js` its output.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_javascript_call_past_a_javascript_twin_proves_nothing() {
    for (name, line, status) in [("twin", 3, "listed"), ("Twin", 6, "gaps")] {
        let [js, ts] = ["js.js", "ts.ts"].map(|end| format!("app/to_twin_{end}:{line} native"));
        assert_calls(
            &format!("app/twin.ts::{name}"),
            &[&ts, &js],
            json!([status, 1, 1]),
        )
        .await;
        assert_calls(
            &format!("app/twin.js::{name}"),
            &[&js],
            json!([status, 0, 1]),
        )
        .await;
    }
}

/// A JavaScript twin that is added after the evidence was captured takes the proof away until
/// the type checker runs again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_javascript_twin_added_later_takes_the_proof_away() {
    let twin = ("app/near_ts.js", "exports.nearTs = () => 2;\n");
    let checkout = imported_files(FILES, "scip-typescript", CAPTURED, Some(twin)).await;
    let mut session = checkout.session();
    let section = callers(&mut session, "app/near_ts.ts::nearTs", json!({}));
    assert_eq!(completeness(&section)["boundSites"], 0, "{section:#}");
    assert!(lines(&section).contains(&"app/from_js.js:4 native".to_owned()));
}

/// A class that a constant holds isn't a class of the constant's name. A constructor inside the
/// heading of a class belongs to another class.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_class_without_a_name_is_no_other_class() {
    for (name, line, expected) in [
        ("Held", 22, json!(["gaps", 0, 1])),
        ("Mixed", 25, json!(["gaps", 1, 0])),
        ("Both", 28, json!(["gaps", 1, 0])),
    ] {
        assert_calls(
            &format!("app/inner_ts.ts::{name}"),
            &[&format!("app/inner_ts.ts:{line} native")],
            expected,
        )
        .await;
    }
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

/// The call view and Sequence follow a proved call into the other language and on from there.
/// They stop at a declaration that proves no body, and keep it as the target.
#[test]
fn graph_and_sequence_follow_only_proved_calls() {
    let (_temp, _, _, store) = imported_store(FILES, "scip-typescript", CAPTURED, None);
    let graph = store.graph().unwrap();
    let pin = store.index_baseline().unwrap();
    let id = |path: &str, name: &str| {
        let mut found = graph
            .nodes
            .iter()
            .filter(|node| node.path == path && node.name == name);
        let id = found.next().unwrap().id.clone();
        assert!(found.next().is_none(), "{path} {name}");
        id
    };
    let views = |seed: &str| {
        let query: ViewQuery =
            serde_json::from_value(json!({"seed":seed,"depth":5,"maxNodes":40})).unwrap();
        let view = store.query_view(&query).unwrap().unwrap();
        let sequence = store.sequence_at(seed, pin, false).unwrap().unwrap();
        let nodes: Vec<_> = view.nodes.into_iter().map(|node| node.id).collect();
        (nodes, sequence)
    };
    for (chain, own, near, name) in [
        (
            "app/chain_js.js",
            "app/own_ts.ts",
            "app/near_ts.ts",
            "nearTs",
        ),
        (
            "app/chain_ts.ts",
            "app/own_js.js",
            "app/near_js.js",
            "nearJs",
        ),
    ] {
        let chained = id(chain, "chained");
        let (own, near) = (id(own, "own"), id(near, name));
        let (nodes, sequence) = views(&chained);
        assert_eq!(nodes, [chained, own.clone(), near.clone()]);
        let steps = calls(&sequence.steps);
        let targets: Vec<_> = steps.iter().map(|step| step.target.as_deref()).collect();
        assert_eq!(targets, [Some(&*own), Some(&*near)], "{steps:#?}");
    }
    for (caller, path, name) in [
        ("app/to_twin_js.js", "app/twin.ts", "twin"),
        ("app/to_ambient_js.js", "app/ambient.ts", "ambient"),
        ("app/to_ambient_ts.ts", "app/ambient.ts", "ambient"),
        ("app/to_typed_ts.ts", "app/typed.d.ts", "typed"),
    ] {
        let called = id(caller, "called");
        let (nodes, sequence) = views(&called);
        assert_eq!(nodes, [called]);
        let steps = calls(&sequence.steps);
        let [step] = &steps[..] else {
            panic!("one call: {steps:#?}");
        };
        assert_eq!(step.target, None);
        let evidence = step.call_evidence.as_ref().unwrap();
        assert_eq!(evidence.boundary_reason, BoundaryReason::Dispatch);
        let target = evidence.dispatch_target.as_ref().unwrap();
        assert_eq!(serde_json::to_value(target).unwrap()["id"], id(path, name));
    }
}

/// A new JavaScript twin stops the call view and Sequence with the source update that adds it,
/// before and after the evidence catches up, and still after another update. Calls from
/// TypeScript go on.
#[test]
fn a_new_twin_stops_graph_and_sequence_at_once() {
    let twin = ("app/near_ts.js", "exports.nearTs = () => 2;\n");
    let (_temp, identity, _, store) =
        imported_store(FILES, "scip-typescript", CAPTURED, Some(twin));
    let targets = |path: &str| {
        let graph = store.graph().unwrap();
        let seed = &graph
            .nodes
            .iter()
            .find(|node| node.path == path && ["linked", "own"].contains(&node.name.as_str()))
            .unwrap()
            .id;
        let query: ViewQuery =
            serde_json::from_value(json!({"seed":seed,"depth":5,"maxNodes":40})).unwrap();
        let view = store.query_view(&query).unwrap().unwrap();
        let pin = store.index_baseline().unwrap();
        let sequence = store.sequence_at(seed, pin, false).unwrap().unwrap();
        let steps = calls(&sequence.steps);
        let followed = steps.iter().filter(|step| step.target.is_some()).count();
        let [step] = &steps[..] else {
            panic!("one call: {steps:#?}");
        };
        let reason = step.call_evidence.as_ref().map(|call| call.boundary_reason);
        (view.nodes.len() - 1, followed, reason)
    };
    let cancel = Arc::new(AtomicBool::new(false));
    assert!(store.semantic_catch_up_pending_for_tests().unwrap());
    let pending = (0, 0, Some(BoundaryReason::CatchingUp));
    assert_eq!(targets("app/from_js.js"), pending);
    assert_eq!(targets("app/own_ts.ts"), (1, 1, Some(BoundaryReason::None)));
    let later = |text| index_edit(&store, &identity.root, ("pkg/later.js", text));
    later("exports.later = 1;\n");
    assert_eq!(targets("app/from_js.js"), pending);
    store.catch_up_semantic_for_tests(&cancel).unwrap();
    // Evidence from before a file was added is only possibly stale then, so Sequence uses none.
    let (nodes, followed, _) = targets("app/from_js.js");
    assert_eq!((nodes, followed), (0, 0));
    later("exports.later = 2;\n");
    assert!(store.semantic_catch_up_pending_for_tests().unwrap());
    assert_eq!(targets("app/from_js.js"), pending);
}

/// A file of the other language that is measured only in part is searched for the name, in the
/// counts of the calls and of the other uses.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_name_too_deep_in_the_other_language_is_a_gap() {
    let checkout = imported().await;
    let mut session = checkout.session();
    for target in ["app/near_ts.ts::deepTs", "app/near_js.js::deepJs"] {
        let section = callers(&mut session, target, json!({"detail":"full"}));
        assert_eq!(completeness(&section)["status"], "gaps", "{section:#}");
        let coverage = &section["meta"]["referenceCoverage"];
        assert_eq!(coverage["gapDocuments"], 1, "{section:#}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_methods_calls_from_the_other_language_are_listed() {
    for (target, call) in [
        ("app/near_ts.ts::NearTs::goTs", "app/from_js.js:10 native"),
        ("app/near_js.js::NearJs::goJs", "app/from_ts.ts:10 native"),
    ] {
        // Another body could run, so the call isn't bound to this one.
        assert_calls(target, &[call], json!(["listed", 0, 1])).await;
    }
}

/// Source of the other language that Trellis can't measure is searched for the name.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_name_in_unmeasured_source_of_the_other_language_is_a_gap() {
    let checkout = imported().await;
    let mut session = checkout.session();
    let target = "app/near_ts.ts::cutTs";
    let section = callers(&mut session, target, json!({}));
    let status = completeness(&section);
    assert_eq!(status["status"], "gaps", "{section:#}");
    assert_eq!(status["reasons"], json!(["unprovenMentions"]));
}

/// #2080: ordinary backslashes in files that Trellis reads only in part spell no name. A `\u` escape
/// still could.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ordinary_backslashes_in_unmeasured_source_are_no_gap() {
    let target = "app/near_ts.ts::nearTs";
    let cut = |text: &str| format!("{text}\nfunction (\n");
    let regex = cut(r"export const route = /^\/posts(\/my)?$/;");
    let string = cut(r"export const lines = 'one\ntwo';");
    let template = cut(r"export const cell = `\t${lines}\``;");
    let escaped = cut(r"\u006eearTs();");
    let ordinary = [
        ("app/cut_regex.ts", regex.as_str()),
        ("app/cut_string.js", &string),
        ("app/cut_template.ts", &template),
    ];
    for (more, status, gaps) in [
        (&ordinary[..], "complete", 0),
        (&[("app/cut_escape.js", escaped.as_str())], "gaps", 1),
    ] {
        let checkout = imported_with(more).await;
        let mut session = checkout.session();
        let section = callers(&mut session, target, json!({"detail":"full"}));
        assert_eq!(completeness(&section)["status"], status, "{section:#}");
        let coverage = &section["meta"]["referenceCoverage"];
        assert_eq!(coverage["gapDocuments"], gaps, "{section:#}");
    }
}

/// `paths` that leave only the other language still leave files to search. Without either, there
/// is none.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn paths_in_the_other_language_are_searched() {
    let checkout = imported_with(&[("tool.py", "def farTs():\n    pass\n")]).await;
    let mut session = checkout.session();
    let target = "pkg/far_ts.ts::farTs";
    let found = callers(&mut session, target, json!({"paths":["app/from_js.js"]}));
    assert_eq!(completeness(&found)["reasons"], json!(["unprovenSites"]));
    let none = callers(
        &mut session,
        target,
        json!({"paths":["app/elsewhere_js.js"]}),
    );
    assert_eq!(completeness(&none)["status"], "complete", "{none:#}");
    let empty = callers(&mut session, target, json!({"paths":["tool.py"]}));
    let status = completeness(&empty);
    assert_eq!(status["reasons"], json!(["noFileSelected"]), "{empty:#}");
}

/// Pages of one row, read at one basis, give the same list across the two languages, and every
/// page counts the whole of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn calls_from_both_languages_page_as_one_list() {
    let checkout = imported().await;
    let mut session = checkout.session();
    let arguments = |extra: Value| {
        let mut all = json!({"schemaVersion":1,"kind":"symbol","target":"app/near_ts.ts::nearTs",
            "aspects":["callers"]});
        all.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        all
    };
    let whole = session.explore(arguments(json!({})));
    success(&whole);
    let expected = section(&whole, "callers");
    let mut paged = Vec::new();
    for offset in 0..lines(expected).len() {
        let page = session.explore(arguments(
            json!({"limit":1,"offset":offset,"expectedBasis":whole["basis"]}),
        ));
        success(&page);
        let page = section(&page, "callers");
        assert_eq!(completeness(page), completeness(expected), "{page:#}");
        paged.extend(lines(page));
    }
    assert_eq!(paged, lines(expected));
}

/// More uses than one read may count leave out the `use` rows, never a call by name from the
/// other language.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn too_many_uses_leave_the_calls_from_the_other_language() {
    // SAFETY: nextest gives this test its own process, and nothing reads the environment yet:
    // each thread takes its limit from it once, when it first needs one.
    unsafe { std::env::set_var("TRELLIS_TEST_SITE_LIMIT", "1") };
    let checkout = imported().await;
    let section = callers(&mut checkout.session(), "app/near_js.js::nearJs", json!({}));
    assert_eq!(section["meta"]["uses"]["notListed"], "tooMany");
    assert_eq!(
        lines(&section),
        ["app/from_ts.ts:4 native", "app/own_js.js:3 native"],
        "{section:#}"
    );
}

/// `rules check` judges a call into the other language as one within a language.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rule_finds_a_call_into_the_other_language() {
    let cases = [
        ("from_js.js::unlinked", "pkg/far_ts.ts::farTs", UNKNOWN),
        ("from_ts.ts::unlinked", "pkg/far_js.js::farJs", UNKNOWN),
        ("from_js.js::linked", "app/near_ts.ts::nearTs", FOUND),
        ("from_ts.ts::linked", "app/near_js.js::nearJs", FOUND),
        // The class, though `new` is resolved to its constructor.
        ("from_js.js::boxed", "app/near_ts.ts::BoxTs", FOUND),
        ("from_ts.ts::boxed", "app/near_js.js::BoxJs", FOUND),
        ("own_ts.ts::boxed", "app/near_ts.ts::BoxTs", FOUND),
        ("own_js.js::boxed", "app/near_js.js::BoxJs", FOUND),
        // Resolved to the declaration file.
        ("to_typed_ts.ts::called", "app/typed.js::typed", UNKNOWN),
        ("to_typed_js.js::called", "app/typed.js::typed", UNKNOWN),
        ("to_typed_ts.ts::made", "app/typed.js::Typed", UNKNOWN),
        // Only declared.
        (
            "to_ambient_ts.ts::called",
            "app/ambient.ts::ambient",
            UNKNOWN,
        ),
        ("to_ambient_js.js::made", "app/ambient.ts::Ambient", UNKNOWN),
        (
            "to_ambient_ts.ts::others",
            "app/ambient.ts::Commented",
            UNKNOWN,
        ),
        (
            "to_ambient_js.js::others",
            "app/ambient.ts::Nested",
            UNKNOWN,
        ),
        (
            "to_ambient_js.js::others",
            "app/ambient.ts::Everywhere",
            UNKNOWN,
        ),
        // JavaScript runs the function in `twin.js`, TypeScript that in `twin.ts`.
        ("to_twin_js.js::called", "app/twin.js::twin", UNKNOWN),
        ("to_twin_js.js::called", "app/twin.ts::twin", UNKNOWN),
        ("to_twin_js.js::made", "app/twin.js::Twin", UNKNOWN),
        ("to_twin_ts.ts::called", "app/twin.ts::twin", FOUND),
        // Another class of the same name.
        (
            "elsewhere_js.js::boxed",
            "app/near_ts.ts::BoxTs",
            ["conforms", "unknown"],
        ),
    ];
    const FOUND: [&str; 2] = ["deviates", "conforms"];
    const UNKNOWN: [&str; 2] = ["unknown"; 2];
    let mut rules = String::from("version=1\n");
    for (index, (caller, target, _)) in cases.iter().enumerate() {
        let [(from, _), (to, name)] = [caller, target].map(|key| key.split_once("::").unwrap());
        rules += &format!(
            "[roles.from{index}]\nselect={{paths=['app/{from}']}}\n\
             [roles.to{index}]\nselect={{paths=['{to}'],name='{name}'}}\n"
        );
        for mode in ["forbid", "require"] {
            rules += &format!(
                "[[rules]]\nid='{mode}{index}'\nfor_each='from{index}'\n{mode}=[{{calls='to{index}'}}]\n"
            );
        }
    }
    let checkout = imported_with(&[(".trellis/rules.toml", &rules)]).await;
    let check = checkout.whole("check", json!({})).await;
    for (index, (caller, target, expected)) in cases.into_iter().enumerate() {
        for (mode, expected) in ["forbid", "require"].into_iter().zip(expected) {
            let found: Vec<_> = check["instances"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|row| row["rule"] == format!("{mode}{index}"))
                .filter(|row| row.to_string().contains(&format!("\"app/{caller}\"")))
                .map(|row| row["status"].as_str().unwrap())
                .collect();
            assert_eq!(found, [expected], "{mode}: {caller} calls {target}");
        }
    }
}
