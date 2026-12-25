//! #1872: the calls written in a closure count for its nearest named function, in a check and
//! in a diff of two checks; layer and access rules already see them, as they work per call site.
use super::access_tests::{check, rows, snapshot, snapshot_in};
use super::diff::{DiffSide, SemanticStanding, diff};
use super::inheritance_tests::{bind_call, produce};
use crate::references::Snapshot;
use serde_json::{Value, json};

/// A rule on `from`, a role's selector, that forbids or requires a call of `forbidden`.
fn rule(mode: &str, from: &str) -> String {
    format!(
        "version=1\n[roles.from]\nselect={from}\n[roles.bad]\nselect={{name='forbidden'}}\n\
         [[rules]]\nid='r'\nfor_each='from'\n{mode}=[{{calls='bad'}}]\n"
    )
}
const RUN: &str = "{name='run'}";

/// `text` at `path`, with its call of `forbidden` bound to that declaration when `bound`.
fn source(path: &str, text: &str, bound: bool) -> Snapshot {
    source_in(&tempfile::tempdir().unwrap(), path, text, bound)
}

/// [`source`], as a revision of the checkout `root`.
fn source_in(root: &tempfile::TempDir, path: &str, text: &str, bound: bool) -> Snapshot {
    let mut snapshot = snapshot_in(root, &[(path, text)]);
    produce(&mut snapshot);
    if bound {
        bind_call(&mut snapshot, path, "forbidden", (path, "forbidden"));
    }
    snapshot
}

/// The one instance of the rule for `run`.
fn instance(mode: &str, snapshot: &Snapshot) -> Value {
    instance_of(mode, RUN, snapshot)
}

/// The one instance of the rule for the declaration that the selector `from` names.
fn instance_of(mode: &str, from: &str, snapshot: &Snapshot) -> Value {
    let data = check(&rule(mode, from), snapshot);
    let instances = data["instances"].as_array().unwrap();
    assert_eq!(instances.len(), 1, "{instances:?}");
    instances[0].clone()
}

#[test]
fn a_forbidden_call_in_a_closure_deviates_for_its_named_function() {
    for (path, text) in [
        (
            "src/lib.rs",
            "fn forbidden() {}\nfn run() { let f = || forbidden(); }\n",
        ),
        (
            "src/lib.rs",
            "fn forbidden() {}\nfn run() { let f = || || forbidden(); }\n",
        ),
        (
            "src/a.ts",
            "function forbidden() {}\nfunction run() { return () => forbidden(); }\n",
        ),
        (
            "src/a.ts",
            "function forbidden() {}\nfunction run() { return () => () => forbidden(); }\n",
        ),
        (
            "src/a.ts",
            "function forbidden() {}\nconst run = () => forbidden();\n",
        ),
        (
            "src/a.js",
            "function forbidden() {}\nfunction run() { return () => forbidden(); }\n",
        ),
        (
            "src/A.java",
            "class A { static void forbidden() {}\n static void run() { Runnable r = () -> forbidden(); } }\n",
        ),
        (
            "src/a.py",
            "def forbidden():\n    pass\ndef run():\n    return lambda: forbidden()\n",
        ),
        (
            "src/a.js",
            "function forbidden() {}\nclass A { run = () => forbidden(); }\n",
        ),
        (
            "src/a.py",
            "def forbidden():\n    pass\nclass A:\n    run = lambda: forbidden()\n",
        ),
    ] {
        let snapshot = source(path, text, true);
        let row = instance("forbid", &snapshot);
        assert_eq!(row["status"], "deviates", "{text}");
        assert_eq!(
            instance("require", &snapshot)["status"],
            "conforms",
            "{text}"
        );
        // The evidence shows where the call is written: its range, and its closure as owner.
        let evidence = row["constraints"][0]["evidence"].as_array().unwrap();
        let call = evidence.iter().find(|e| e["kind"] == "call").unwrap();
        let closure = snapshot.documents[0]
            .declarations
            .iter()
            .find(|d| call["syntaxId"] == json!(d.syntax_id))
            .unwrap();
        assert_eq!(closure.kind, "anonymousFunction", "{text}");
        let start = text.rfind("forbidden()").unwrap();
        assert_eq!(call["range"]["start"], json!(start), "{text}");
    }
}

#[test]
fn an_unbound_call_in_a_closure_keeps_a_forbidden_call_unknown() {
    for text in [
        "function forbidden() {}\nfunction run() { return () => forbidden(); }\n",
        "function forbidden() {}\nconst run = () => () => forbidden();\n",
    ] {
        let row = instance("forbid", &source("src/a.ts", text, false));
        assert_eq!(row["status"], "unknown", "{text}");
        assert_eq!(
            row["unresolved"],
            json!(["call_binding_incomplete"]),
            "{text}"
        );
    }
}

#[test]
fn a_named_nested_function_keeps_the_calls_of_its_closures() {
    for text in [
        "function forbidden() {}\nfunction run() { function inner() { forbidden(); } }\n",
        "function forbidden() {}\nfunction run() { return () => { function inner() { return () => forbidden(); } }; }\n",
    ] {
        let snapshot = source("src/a.ts", text, true);
        assert_eq!(
            instance("forbid", &snapshot)["status"],
            "conforms",
            "{text}"
        );
        let required = instance("require", &snapshot);
        assert_eq!(required["status"], "unknown", "{text}");
        assert_eq!(
            required["unresolved"],
            json!(["required_call_absent"]),
            "{text}"
        );
        for (mode, status) in [("forbid", "deviates"), ("require", "conforms")] {
            let inner = instance_of(mode, "{name='inner'}", &snapshot);
            assert_eq!(inner["status"], status, "{mode}: {text}");
        }
    }
}

/// #1886: a call in an unnamed `function` still counts for the function around it.
#[test]
fn a_call_in_an_unnamed_function_still_deviates() {
    let text = "function forbidden(i) {}\nfunction boot(items) { items.forEach(function (i) { forbidden(i); }); }\n";
    for path in ["src/a.js", "src/a.ts"] {
        let rule = rule("forbid", "{name='boot'}");
        let data = check(&rule, &source(path, text, true));
        assert_eq!(data["instances"][0]["status"], "deviates", "{path}");
    }
    // A name in one is still the nearest named function of its arrow function.
    let text = "function forbidden() {}\n(function () { const load = () => forbidden(); function boot() { load(); } })();\n";
    let load = instance_of("forbid", "{name='load'}", &source("src/a.js", text, true));
    assert_eq!(load["status"], "deviates");
    // A class field in the value of `api` isn't one: its calls count for `api`.
    let text = "function forbidden() {}\nconst api = function () { class B { load = () => forbidden(); } return B; };\n";
    let api = instance_of("forbid", "{name='api'}", &source("src/a.js", text, true));
    assert_eq!(api["status"], "deviates");
}

/// #1886: the caller in a call's evidence is the function around an unnamed `function`, as
/// before that `function` was a declaration. An arrow function's calls have none (#1894).
#[test]
fn the_caller_of_a_call_in_an_unnamed_function_is_around_it() {
    for (body, name) in [
        ("each(function () { forbidden(); });", Some("run")),
        (
            "each(function () { each(function* () { forbidden(); }); });",
            Some("run"),
        ),
        ("each(() => forbidden());", None),
        ("each(() => { each(function () { forbidden(); }); });", None),
    ] {
        let text = format!(
            "function forbidden() {{}}\nfunction each(f) {{}}\nfunction run() {{ {body} }}\n"
        );
        let row = instance("forbid", &source("src/a.ts", &text, true));
        let evidence = row["constraints"][0]["evidence"].as_array().unwrap();
        // The calls of `each` have rows too.
        let start = text.rfind("forbidden()").unwrap();
        let call = evidence
            .iter()
            .find(|e| e["kind"] == "call" && e["range"]["start"] == start)
            .unwrap();
        assert_eq!(call["caller"]["name"], json!(name), "{text}");
        let key = name.map(|name| format!("src/a.ts::{name}"));
        assert_eq!(call["caller"]["stableLookupKey"], json!(key), "{text}");
    }
}

/// The kinds of the deviating declarations of `text` when the role selects every file. No
/// closure with a declaration that has its calls gets an instance of its own.
fn deviating(path: &str, text: &str) -> Vec<String> {
    let snapshot = source(path, text, true);
    let data = check(&rule("forbid", "{paths=['src/**']}"), &snapshot);
    let instances = data["instances"].as_array().unwrap();
    let declarations = snapshot.documents[0].declarations.iter();
    assert_eq!(
        instances.len(),
        declarations
            .filter(|d| d.kind != "anonymousFunction")
            .count(),
        "{text}"
    );
    instances
        .iter()
        .filter(|row| row["status"] == "deviates")
        .map(|row| {
            let mut declarations = snapshot.documents[0].declarations.iter();
            let target = declarations.find(|d| row["target"]["sid"] == json!(d.syntax_id));
            target.unwrap().kind.clone()
        })
        .collect()
}

#[test]
fn a_role_that_selects_by_path_reports_a_closures_call_once() {
    for (path, text, kind) in [
        (
            "src/a.ts",
            "function forbidden() {}\nfunction run() { return () => () => forbidden(); }\n",
            "function",
        ),
        // With no named function around it, the innermost executable container has the call.
        (
            "src/lib.rs",
            "fn forbidden() {}\nstatic RUN: fn() = || forbidden();\n",
            "module",
        ),
        (
            "src/A.java",
            "class A { static void forbidden() {}\n Runnable run = () -> forbidden(); }\n",
            "type",
        ),
        (
            "src/lib.rs",
            "fn forbidden() {}\nstruct A;\nimpl A { const RUN: fn() = || forbidden(); }\n",
            "implementation",
        ),
        (
            "src/a.ts",
            "function forbidden() {}\nfunction each(f) {}\nnamespace N { each(() => forbidden()); }\n",
            "namespace",
        ),
    ] {
        assert_eq!(deviating(path, text), [kind], "{text}");
    }
}

/// #1872's known limit: these own no calls, and no closure's calls count for them (#1882).
#[test]
fn a_static_or_field_selected_by_name_has_no_calls() {
    for (path, text) in [
        (
            "src/lib.rs",
            "fn forbidden() {}\nstatic run: fn() = || forbidden();\n",
        ),
        (
            "src/A.java",
            "class A { static void forbidden() {}\n Runnable run = () -> forbidden(); }\n",
        ),
    ] {
        let row = instance("forbid", &source(path, text, true));
        assert_eq!(row["status"], "conforms", "{text}");
    }
}

/// A call that is only in test code inside a production function counts for that function,
/// written directly or in a closure (#1883).
#[test]
fn a_test_only_statement_counts_for_its_production_function() {
    for call in ["forbidden();", "each(|| forbidden());"] {
        let text = format!(
            "fn each(_: impl Fn()) {{}}\nfn forbidden() {{}}\nfn run() {{ #[cfg(test)] {call} }}\n"
        );
        let mut snapshot = source("src/lib.rs", &text, true);
        if call.starts_with("each") {
            bind_call(&mut snapshot, "src/lib.rs", "each", ("src/lib.rs", "each"));
        }
        assert_eq!(
            instance("forbid", &snapshot)["status"],
            "deviates",
            "{call}"
        );
        let data = check(&rule("forbid", "{paths=['src/**']}"), &snapshot);
        assert_eq!(data["testOnly"], json!([]), "{call}");
    }
}

/// An exception for a function covers the calls in its closures, as it does its own.
#[test]
fn an_exception_for_a_function_covers_its_closures_calls() {
    let rule = rule("forbid", "{paths=['src/**']}");
    for body in ["forbidden();", "let f = || forbidden();"] {
        let text = format!("fn forbidden() {{}}\nfn run() {{ {body} }}\n");
        let snapshot = source("src/lib.rs", &text, true);
        let run = &instance("forbid", &snapshot)["target"];
        let exception = format!(
            "[[exceptions]]\nrule='r'\ntarget={{source_set={},language='rust',path='src/lib.rs',sid={}}}\nreason='Reviewed.'\n",
            run["sourceSetId"], run["sid"]
        );
        let data = check(&format!("{rule}{exception}"), &snapshot);
        let deviating: Vec<_> = data["instances"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["status"] == "deviates")
            .map(|row| (&row["target"], &row["excepted"]))
            .collect();
        assert_eq!(deviating, [(run, &json!(true))], "{text}");
    }
}

/// An exception that names a closure matches nothing: the closure has no instance.
#[test]
fn an_exception_for_a_closure_matches_nothing() {
    let text = "fn forbidden() {}\nfn run() { let f = || forbidden(); }\n";
    let snapshot = source("src/lib.rs", text, true);
    let closure = snapshot.documents[0]
        .declarations
        .iter()
        .find(|d| d.kind == "anonymousFunction")
        .unwrap();
    let exception = format!(
        "[[exceptions]]\nrule='r'\ntarget={{source_set='{}',language='rust',path='src/lib.rs',sid='{}'}}\nreason='Reviewed.'\n",
        closure.document.source_set_id, closure.syntax_id
    );
    let rule = rule("forbid", "{paths=['src/**']}");
    let data = check(&format!("{rule}{exception}"), &snapshot);
    let deviating: Vec<_> = data["instances"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["status"] == "deviates")
        .collect();
    assert_eq!(deviating.len(), 1);
    assert_eq!(deviating[0]["excepted"], false);
    assert_ne!(deviating[0]["target"]["sid"], json!(closure.syntax_id));
}

#[test]
fn the_diff_reports_a_forbidden_call_added_in_a_closure() {
    // Every side is a revision of one checkout, as in a real diff.
    let root = tempfile::tempdir().unwrap();
    let side = |body: &str| {
        let text = format!("function forbidden() {{}}\nfunction run() {{ {body} }}\n");
        check(
            &rule("forbid", RUN),
            &source_in(&root, "src/a.ts", &text, !body.is_empty()),
        )
    };
    let standing = [(
        ("typescript".to_owned(), "src/a.ts".to_owned()),
        SemanticStanding::Complete,
    )]
    .into_iter()
    .collect();
    let (base, head) = (side(""), side("return () => forbidden();"));
    let own = side("forbidden();");
    let both = side("forbidden(); return () => forbidden();");
    let of = |check| DiffSide {
        check,
        standing: &standing,
        workspace: None,
        guards: None,
        explain: true,
    };
    let answer = diff(of(&base), of(&head), &mut || Ok(())).unwrap();
    assert_eq!(answer["counts"]["new"], 1, "{answer}");
    assert_eq!(answer["new"][0]["head"]["status"], "deviates");
    // A second call is nothing new, in a closure or not.
    let answer = diff(of(&own), of(&both), &mut || Ok(())).unwrap();
    assert_eq!(answer["counts"]["new"], 0, "{answer}");
    assert_eq!(answer["counts"]["unchanged"], 1, "{answer}");
}

/// Layer and access rules judge each call site, so a closure's call is judged as the
/// function's own is.
#[test]
fn layer_and_access_rules_see_a_call_in_a_closure() {
    let layers = |db: u8, web: u8| {
        format!(
            "version=1\n[layers.db]\norder={db}\npaths=['src/db.ts']\n[layers.web]\norder={web}\npaths=['src/a.ts']\n"
        )
    };
    let within = "version=1\n[layers.one]\norder=1\npaths=['src/**']\n[[access_rules]]\nid='w'\nselect=[{layer='one'}]\nwithin='forbid_calls'\n";
    let forbid = "[[access_rules]]\nid='x'\nselect=[{layer='db'}]\nforbid_from=['web']\n";
    for (rule, config) in [
        ("$layers", layers(1, 2)),
        ("x", layers(2, 1) + forbid),
        ("w", within.to_owned()),
    ] {
        let judged = |body: &str| {
            let text =
                format!("import {{ save }} from './db';\nexport function run() {{ {body} }}\n");
            let mut snapshot = snapshot(&[
                ("src/a.ts", &text),
                ("src/db.ts", "export function save() {}\n"),
            ]);
            produce(&mut snapshot);
            bind_call(&mut snapshot, "src/a.ts", "save", ("src/db.ts", "save"));
            let data = check(&config, &snapshot);
            let instances = data["instances"].as_array().unwrap();
            let row = instances.iter().find(|row| row["rule"] == rule).unwrap();
            let calls = row["kindCounts"]["call"].clone();
            (rows(&data, "instances", rule), calls)
        };
        let own = judged("save();");
        assert_eq!(own, judged("return () => save();"), "{rule}");
        assert_eq!(own.1, 1, "{rule}");
        assert_eq!(own.0[0].2, "deviates", "{rule}");
    }
}
