#![cfg(feature = "test-support")]
//! #2006: `callers` of a constructor also searches for `new` with its class's name, and says so
//! where the calls that create an object can't be searched for. The bindings come from real
//! scip-typescript output (`tests/fixtures/callers_constructors`).
use crate::explore_catalog::{Checkout, Session, completeness, section, success};
use crate::explore_uses::{callers, imported_files, lines, stale_warnings};
use serde_json::{Value, json};

macro_rules! workspace {
    ($($path:literal),* $(,)?) => {
        &[$((
            $path,
            include_str!(concat!("../fixtures/callers_constructors/workspace/", $path)),
        )),*]
    };
}
const FILES: &[(&str, &str)] = workspace![
    "app/box_ts.ts",
    "app/crate_js.js",
    "app/elsewhere.ts",
    "app/escaped.js",
    "app/from_js.js",
    "app/from_ts.ts",
    "app/odd.js",
    "app/to_typed.ts",
    "app/typed.d.ts",
    "app/typed.js",
    "app/unnamed.ts",
    "package.json",
    "tsconfig.json",
];
const CAPTURED: (&[&str], &[u8]) = (
    &["javascript", "typescript"],
    include_bytes!("../fixtures/callers_constructors/typescript.scip"),
);
const BOX: &str = "app/box_ts.ts::Box::constructor";
const CRATE: &str = "app/crate_js.js::Crate::constructor";

/// The workspace with `more` files and its captured evidence, then `edit` indexed without a new
/// producer run.
async fn imported_with(more: &[(&str, &str)], edit: Option<(&str, &str)>) -> Checkout {
    imported_files(&[FILES, more].concat(), "scip-typescript", CAPTURED, edit).await
}

/// The full list, whose rows can take more than one page. The rest is the first page's.
fn all_calls(session: &mut Session, target: &str) -> Value {
    let page = |session: &mut Session, offset: &Value| {
        callers(session, target, json!({"detail":"full","offset":offset}))
    };
    let mut all = page(session, &json!(0));
    let mut next = all["page"]["nextOffset"].clone();
    while !next.is_null() {
        let more = page(session, &next);
        let rows = more["rows"].as_array().unwrap();
        assert!(!rows.is_empty(), "{more:#}");
        all["rows"].as_array_mut().unwrap().extend_from_slice(rows);
        next = more["page"]["nextOffset"].clone();
    }
    all
}

/// Each listed call as `file:line match`, in the list's order.
fn matches(section: &Value) -> Vec<String> {
    section["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["type"] == "incoming_call")
        .map(|row| {
            let row = &row["row"];
            let key = row["callerDisplayKey"].as_str().unwrap();
            let line = &row["lines"]["start"];
            // A caller without a name is `file#kind@offset`.
            let path = key.split("::").next().unwrap().split('#').next().unwrap();
            format!("{path}:{line} {}", row["bindingMatch"].as_str().unwrap())
        })
        .collect()
}

/// Every `new` call of the class and every call named `constructor` that may create one of its
/// objects is listed, those proved first. One that isn't clearly a `new` call isn't proved.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_constructors_callers_are_the_new_calls_of_its_class() {
    let checkout = imported_with(&[], None).await;
    let mut session = checkout.session();
    for (target, calls, unproven, elsewhere) in [
        (
            BOX,
            &[
                "app/box_ts.ts:25 boundHere",
                "app/from_js.js:4 boundHere",
                "app/from_js.js:6 boundHere",
                "app/from_js.js:8 pointsHere",
                "app/box_ts.ts:5 noTarget",
                "app/box_ts.ts:9 noTarget",
                "app/box_ts.ts:26 noTarget",
                "app/crate_js.js:7 noTarget",
                "app/crate_js.js:11 noTarget",
                "app/crate_js.js:16 noTarget",
                "app/elsewhere.ts:17 noTarget",
                "app/escaped.js:11 noTarget",
                "app/from_ts.ts:11 noTarget",
                "app/from_ts.ts:14 noTarget",
                "app/box_ts.ts:27 pointsElsewhere",
                "app/odd.js:18 pointsElsewhere",
                "app/to_typed.ts:3 pointsElsewhere",
            ][..],
            json!({"pointsHere":1,"noTarget":10,"pointsElsewhere":3}),
            // Of other classes: `same::Box`, `sub::Box`, which runs this constructor although
            // it has none of its own, and the class named `constructor`.
            3,
        ),
        (
            CRATE,
            &[
                "app/crate_js.js:16 boundHere",
                "app/from_ts.ts:5 boundHere",
                "app/from_ts.ts:9 pointsHere",
                "app/crate_js.js:7 noTarget",
                "app/crate_js.js:11 noTarget",
                "app/crate_js.js:16 noTarget",
                "app/box_ts.ts:5 noTarget",
                "app/box_ts.ts:9 noTarget",
                "app/box_ts.ts:26 noTarget",
                "app/escaped.js:11 noTarget",
                "app/from_ts.ts:7 noTarget",
                "app/odd.js:18 pointsElsewhere",
            ],
            json!({"pointsHere":1,"noTarget":8,"pointsElsewhere":1}),
            1,
        ),
    ] {
        let full = all_calls(&mut session, target);
        assert_eq!(matches(&full), calls, "{full:#}");
        let status = completeness(&full);
        assert_eq!(status["status"], "listed", "{full:#}");
        assert_eq!(status["reasons"], json!(["unprovenSites"]), "{full:#}");
        assert_eq!(status["unprovenBindings"], unproven, "{full:#}");
        let incoming = &full["meta"]["native"]["incoming"];
        assert_eq!(incoming["boundElsewhereOmitted"], elsewhere, "{full:#}");
        // No place is also listed as a use.
        let compact = lines(&callers(&mut session, target, json!({})));
        let native: Vec<_> = calls
            .iter()
            .map(|call| format!("{} native", call.split_once(' ').unwrap().0))
            .collect();
        let shown: Vec<_> = compact
            .iter()
            .filter(|row| {
                calls
                    .iter()
                    .any(|call| row.starts_with(call.split_once(' ').unwrap().0))
            })
            .cloned()
            .collect();
        assert_eq!(shown, native, "{compact:#?}");
    }
}

/// The row still shows the property that the binding names, though it is `noTarget`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_call_of_a_property_keeps_its_binding() {
    let checkout = imported_with(&[], None).await;
    let full = all_calls(&mut checkout.session(), BOX);
    let row = full["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| &row["row"])
        .find(|row| row["bindingMatch"] == "noTarget")
        .unwrap();
    assert!(
        row["binding"].to_string().contains("Object#constructor."),
        "{row:#}"
    );
}

/// Names written with escapes are the same names, and a `new` before a space outside ASCII may be
/// a `new` call.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn escaped_names_and_other_spaces_are_found() {
    let checkout = imported_with(&[], None).await;
    let mut session = checkout.session();
    let property = "app/escaped.js:11 noTarget";
    for (target, expected) in [
        (
            r"\u0058::constructor",
            &[
                "app/escaped.js:10 boundHere",
                "app/escaped.js:10 boundHere",
                property,
            ][..],
        ),
        (
            r"Escaped::constr\u0075ctor",
            &["app/escaped.js:10 boundHere", property],
        ),
        (
            "Spaced::constructor",
            &["app/escaped.js:10 pointsHere", property],
        ),
    ] {
        let target = format!("app/escaped.js::{target}");
        let full = all_calls(&mut session, &target);
        let found: Vec<_> = matches(&full)
            .into_iter()
            .filter(|row| row.starts_with("app/escaped.js"))
            .collect();
        assert_eq!(found, expected, "{full:#}");
    }
}

/// The names of both searches are counted, and a file that spells either in unmeasured source is
/// one gap.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn both_names_are_counted_and_looked_for() {
    let broken = "function broken( {\n  new Box(1); class Lost { constructor( { }\n";
    let checkout = imported_with(&[("app/broken.js", broken)], None).await;
    let mut session = checkout.session();
    let full = all_calls(&mut session, BOX);
    let status = completeness(&full);
    assert_eq!(status["status"], "gaps", "{full:#}");
    assert_eq!(status["unprovenMentions"], 1, "{full:#}");
    assert_eq!(full["meta"]["referenceCoverage"]["gapDocuments"], 1);
    let count = |target: &str| {
        let full = all_calls(&mut checkout.session(), target);
        full["meta"]["native"]["incoming"]["match"]["sameNameDeclarations"]
            .as_u64()
            .unwrap()
    };
    let class = count("app/box_ts.ts::Box");
    let constructor = count("app/unnamed.ts::Mixed::constructor");
    assert!(class > 1 && constructor > 1);
    assert_eq!(count(BOX), class + constructor);
    // The class is named `constructor` too, which is one name.
    assert_eq!(count("app/odd.js::constructor::constructor"), constructor);
}

/// Until the evidence has caught up with an edit, no call is proved, also in the other files. All
/// are still listed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn older_evidence_proves_no_new_call() {
    let text = FILES
        .iter()
        .find(|(path, _)| *path == "app/from_js.js")
        .unwrap()
        .1;
    let edited = format!("{text}\nexports.more = () => new Box(6);\n");
    let checkout = imported_with(&[], Some(("app/from_js.js", &edited))).await;
    let full = all_calls(&mut checkout.session(), BOX);
    let bound: Vec<_> = matches(&full)
        .into_iter()
        .filter(|row| row.ends_with("boundHere"))
        .collect();
    assert!(bound.is_empty(), "{full:#}");
    assert_eq!(completeness(&full)["boundSites"], 0, "{full:#}");
    for place in [
        "app/box_ts.ts:25 ",
        "app/from_js.js:4 ",
        "app/from_js.js:6 ",
        "app/from_js.js:8 ",
        "app/from_js.js:14 ",
    ] {
        assert!(
            matches(&full).iter().any(|row| row.starts_with(place)),
            "{place}: {full:#}"
        );
    }
}

/// Without a type checker, the text before the name tells which calls are listed. None is proved.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_evidence_new_calls_are_listed_by_name() {
    let checkout = Checkout::with_files(FILES).await;
    let mut session = checkout.session();
    let full = all_calls(&mut session, BOX);
    let places: Vec<_> = matches(&full)
        .into_iter()
        .filter(|row| row.contains("/from_") || row.contains("/box_ts"))
        .collect();
    let expected = [
        "app/box_ts.ts:5",
        "app/box_ts.ts:9",
        "app/box_ts.ts:25",
        "app/box_ts.ts:26",
        "app/box_ts.ts:27",
        "app/from_js.js:4",
        "app/from_js.js:6",
        "app/from_js.js:8",
        "app/from_ts.ts:11",
        "app/from_ts.ts:14",
    ]
    .map(|place| format!("{place} noTarget"));
    assert_eq!(places, expected, "{full:#}");
}

/// Each constructor of a class with overloads is found by the class's name. The type checker
/// doesn't say which of them a call is resolved to.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_overloaded_constructor_has_the_calls_of_its_class() {
    let checkout = imported_with(&[], None).await;
    let mut session = checkout.session();
    let overloads = session.explore(json!({"schemaVersion":1,"kind":"symbol",
        "target":"app/box_ts.ts::Many::constructor"}));
    success(&overloads);
    let overloads = overloads["data"]["candidates"].as_array().unwrap();
    assert_eq!(overloads.len(), 3, "{overloads:#?}");
    for overload in overloads {
        let full = all_calls(
            &mut session,
            overload["identity"]["syntaxId"].as_str().unwrap(),
        );
        let many: Vec<_> = matches(&full)
            .into_iter()
            .filter(|row| row.starts_with("app/box_ts.ts:28 "))
            .collect();
        assert_eq!(many, ["app/box_ts.ts:28 noTarget"; 2], "{full:#}");
    }
}

/// The constructor of a class without a name has nothing to search for, whatever is around it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_class_without_a_name_cant_be_searched_for() {
    let checkout = imported_with(&[], None).await;
    let mut session = checkout.session();
    for (target, not_listed) in [
        ("app/unnamed.ts::Held::constructor", "app/unnamed.ts:7 "),
        ("app/unnamed.ts::Mixed::constructor", "app/unnamed.ts:12 "),
    ] {
        let full = all_calls(&mut session, target);
        let status = completeness(&full);
        assert_eq!(status["status"], "gaps", "{full:#}");
        assert_eq!(status["reasons"][0], "constructorCalls", "{full:#}");
        assert!(
            !matches(&full).iter().any(|row| row.starts_with(not_listed)),
            "{full:#}"
        );
        assert!(
            status["note"].as_str().unwrap().contains("`new X(`"),
            "{full:#}"
        );
    }
}

/// A static method or an object's method named `constructor` is a method like any other. A class
/// can have that name too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn other_methods_named_constructor_are_searched_by_that_name_only() {
    let checkout = imported_with(&[], None).await;
    let mut session = checkout.session();
    let full = all_calls(&mut session, "app/odd.js::Still::constructor");
    // Line 11 calls it, but the type checker binds that call, like the `new` calls of a property,
    // to the library's `Object#constructor`. Such calls are left out for any method.
    assert_eq!(
        matches(&full),
        ["app/odd.js:18 pointsElsewhere"],
        "{full:#}"
    );
    let full = all_calls(&mut session, "app/odd.js::constructor::constructor");
    let found = matches(&full);
    assert_eq!(found[0], "app/odd.js:4 boundHere", "{full:#}");
    assert!(
        found.contains(&"app/box_ts.ts:5 noTarget".to_owned()),
        "{full:#}"
    );
}

/// Python's `__init__` and `__new__`, also under an `if`. A function of that name elsewhere is
/// searched like any other, and the reason leaves the rest of the answer as it is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_python_constructor_cant_be_searched_for_by_its_class() {
    let source = "class Base:\n    def __init__(self):\n        def __new__():\n            pass\n\n    \
         if True:\n        def __new__(cls):\n            return super().__new__(cls)\n\n\n\
         class One(Base):\n    def __init__(self):\n        super().__init__()\n\n\n\
         class Two(Base):\n    def __init__(self):\n        super().__init__()\n\n\n\
         def __init__():\n    pass\n";
    let checkout = Checkout::with_files(&[
        (
            "pyproject.toml",
            "[project]\nname = 'shop'\nversion = '1'\n",
        ),
        ("shop.py", source),
        // Python reads the wide letter as `i`.
        (
            "wide.py",
            "class Wide:\n    def __ｉnit__(self):\n        pass\n",
        ),
        ("tool.js", "exports.a = 1;\n"),
    ])
    .await;
    let mut session = checkout.session();
    let mut status = |target: &str| completeness(&all_calls(&mut session, target)).clone();
    for target in [
        "shop.py::Base::__init__",
        "shop.py::Base::__new__",
        "wide.py::Wide::__ｉnit__",
    ] {
        let status = status(target);
        assert_eq!(status["status"], "gaps", "{target}: {status:#}");
        assert_eq!(
            status["reasons"],
            json!(["constructorCalls", "unprovenSites"]),
            "{target}: {status:#}"
        );
    }
    for target in [
        "shop.py::Base",
        "shop.py::__init__",
        "shop.py::Base::__init__::__new__",
    ] {
        let reasons = status(target)["reasons"].to_string();
        assert!(!reasons.contains("constructorCalls"), "{target}: {reasons}");
    }
    // Pages of one call each. The reason is on both, and only the first is cut. A full answer says
    // so in `truncated`, a compact one only by its next offset.
    for (detail, calls) in [
        ("compact", ["shop.py:13 native", "shop.py:18 native"]),
        ("full", ["shop.py:13 noTarget", "shop.py:18 noTarget"]),
    ] {
        let mut paged = Vec::new();
        let mut basis = Value::Null;
        for offset in 0..2 {
            let mut arguments = json!({"schemaVersion":1,"kind":"symbol",
                "target":"shop.py::Base::__init__","aspects":["callers"],"detail":detail,
                "limit":1,"offset":offset});
            if offset > 0 {
                arguments["expectedBasis"] = basis.clone();
            }
            let page = session.explore(arguments);
            success(&page);
            basis = page["basis"].clone();
            let page = section(&page, "callers");
            let status = completeness(page);
            assert_eq!(status["status"], "gaps", "{page:#}");
            assert_eq!(status["reasons"][0], "constructorCalls", "{page:#}");
            assert_eq!(page["page"]["nextOffset"].is_null(), offset > 0, "{page:#}");
            if detail == "full" {
                assert_eq!(status["truncated"], offset == 0, "{page:#}");
                paged.extend(matches(page));
            } else {
                paged.extend(lines(page));
            }
        }
        assert_eq!(paged, calls, "{detail}");
    }
    let empty = callers(
        &mut session,
        "shop.py::Base::__init__",
        json!({"paths":["tool.js"]}),
    );
    assert_eq!(completeness(&empty)["reasons"], json!(["noFileSelected"]));
}

/// Java's index has no name for `new X()`, so nothing that it creates can be searched for.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_java_type_cant_be_searched_for_by_its_name() {
    let source = "class Plain {\n  Plain() {}\n}\nabstract class Part {}\ninterface Role {}\n\
         record Pair(int a) {\n  Pair {\n  }\n}\nenum Kind {\n  A;\n  Kind() {}\n}\n\
         @interface Mark {}\nclass Use {\n  Object made() { return new Plain(); }\n}\n";
    let checkout = Checkout::with_files(&[("Types.java", source)]).await;
    let mut session = checkout.session();
    for (target, unsearched) in [
        ("Plain", true),
        ("Plain::Plain", true),
        ("Part", true),
        ("Role", true),
        ("Pair", true),
        ("Pair::Pair", true),
        ("Kind::Kind", true),
        ("Kind", false),
        ("Mark", false),
    ] {
        let target = format!("Types.java::{target}");
        let section = callers(&mut session, &target, json!({}));
        let status = completeness(&section);
        let mut reasons = Vec::new();
        if unsearched {
            reasons.push("constructorCalls");
        }
        // #2116: a type can also be used without a call. Only a constructor's key has two names.
        if target.matches("::").count() == 1 {
            reasons.push("usesNotChecked");
        }
        assert_eq!(status["status"], "gaps", "{target}: {section:#}");
        assert_eq!(status["reasons"], json!(reasons), "{target}: {section:#}");
    }
}

/// #2088: the callers of a constructor list the `new` calls of its class, so an edit never leaves
/// one out.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_call_is_not_left_out_after_an_edit() {
    let path = "app/box_ts.ts";
    let text = FILES.iter().find(|(known, _)| *known == path).unwrap().1;
    let edited = format!("{text}// edited\n");
    let only = json!({"paths":[path]});
    let fresh = imported_with(&[], None).await;
    let before = first_calls(&mut fresh.session(), &only);
    assert!(
        before.contains(&format!("{path}:25 boundHere")),
        "{before:?}"
    );
    let checkout = imported_with(&[], Some((path, &edited))).await;
    let mut session = checkout.session();
    let after = first_calls(&mut session, &only);
    assert!(
        after
            .iter()
            .any(|call| call.starts_with("app/box_ts.ts:25 ")),
        "{after:?}"
    );
    let warnings = stale_warnings(&mut session, BOX, &only);
    assert!(warnings.concat().is_empty(), "{warnings:?}");
}

/// The first page of the constructor's calls, as [`matches`] gives them.
fn first_calls(session: &mut Session, only: &Value) -> Vec<String> {
    let mut arguments = only.clone();
    arguments["detail"] = json!("full");
    matches(&callers(session, BOX, arguments))
}
