#![cfg(feature = "test-support")]
//! #1852: a compact Explore answer says what the full one says, in fewer bytes: the same rows
//! and counts, every sign of incompleteness as a code, and a page that fits a text client.
use crate::explore_catalog::{
    Checkout, Session, codes, completeness, expanded_rows, files, reasons, rows, section, success,
    typed_rows,
};
use crate::explore_restore;
use crate::graph_fixtures::{Publisher, Spec, bind};
use crate::graph_query_store::ReferenceCheckout;
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use trellis::store::topology::{TopologyRoots, WorkspaceIdentity};

/// Every row tag an Explore section can hold.
const TAGS: [&str; 28] = [
    "app",
    "configured_dependency",
    "declaration",
    "endpoint",
    "endpoint_site",
    "governance",
    "handler",
    "incoming_call",
    "language",
    "membership",
    "metric",
    "no_app",
    "observed_user",
    "outgoing_call",
    "producerCalls",
    "reference_external_package",
    "reference_group",
    "reference_module",
    "reference_production",
    "reference_test",
    "reference_unresolved",
    "references",
    "rule_external_package",
    "rule_instance",
    "rule_test_only",
    "rule_unassigned",
    "source_line",
    "workspace_status",
];

pub(super) async fn published(spec: &Spec) -> Checkout {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("checkout");
    std::fs::create_dir_all(root.join(".git")).unwrap();
    let identity = WorkspaceIdentity::discover(Some(&root), &root)
        .unwrap()
        .attach_marker()
        .unwrap();
    let mut publisher = Publisher::open(temp.path(), &root);
    publisher
        .store
        .mcp_prepare_virgin_queue_for_tests()
        .unwrap();
    publisher.publish(spec);
    drop(publisher);
    let topology =
        TopologyRoots::isolated_for_tests(temp.path().join("cache"), temp.path().join("data"));
    Checkout::published(temp, identity, topology).await
}

/// Ask for one aspect in both detail modes and compare them. Adds the row tags it saw.
pub(super) fn compare(
    session: &mut Session,
    mut arguments: Value,
    seen: &mut BTreeSet<String>,
) -> Value {
    arguments["schemaVersion"] = json!(1);
    let compact = session.explore(arguments.clone());
    arguments["detail"] = json!("full");
    let full = session.explore(arguments.clone());
    success(&compact);
    success(&full);
    // #1972: a compact call list has its status and no `partial`.
    let calls = completeness(&full["data"]["sections"][0]).is_object();
    if calls {
        assert!(compact.get("partial").is_none(), "{compact}");
    }
    for field in ["partial", "truncated"] {
        if compact["data"]["sections"][0]["page"] == full["data"]["sections"][0]["page"]
            && !(calls && field == "partial")
        {
            assert_eq!(
                compact.get(field).unwrap_or(&json!(false)),
                &full[field],
                "{field}: {compact}"
            );
        }
    }
    let mut short = compact["data"]["sections"][0].clone();
    let whole = &full["data"]["sections"][0];
    // One section's labels are the envelope's.
    short["meta"]["labels"] = json!({"warnings":compact["warnings"]});
    explore_restore::same_section(&short, whole);
    let count = short["rows"].as_array().unwrap().len();
    let detailed = whole["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| !explore_restore::without_files(row) && !explore_restore::importers_row(row))
        .count();
    assert!(count >= detailed, "{arguments}");
    if full["truncated"] == false {
        assert_eq!(count, detailed, "{arguments}");
    }
    seen.extend(
        typed_rows(&short)
            .iter()
            .map(|row| row["type"].as_str().unwrap().to_owned()),
    );
    explained(&compact);
    compact
}

/// Nothing hides that an answer is incomplete: a partial or truncated section says so in the
/// envelope, and a partial one has a code or is cut.
fn explained(answer: &Value) {
    if answer["partial"] == true {
        assert!(
            !codes(answer).is_empty() || answer["truncated"] == true,
            "{answer}"
        );
    }
    for warning in answer["warnings"].as_array().into_iter().flatten() {
        let fields: Vec<_> = warning.as_object().unwrap().keys().collect();
        assert!(
            fields == ["code"] || fields == ["code", "count"],
            "{warning}"
        );
    }
}

/// #1863: so does an answer over an index without files, whose code is `indexEmpty`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_short_restores_an_answer_over_an_empty_index() {
    let rules = "version = 1\n[layers.core]\norder = 1\npaths = [\"src/**\"]\n";
    let checkout = Checkout::with_files(&[(".trellis/rules.toml", rules)]).await;
    let mut session = checkout.session();
    for (kind, target, aspect) in [
        ("workspace", ".", "structure"),
        ("layer", "core", "structure"),
        ("layer", "core", "references"),
        ("layer", "core", "rules"),
    ] {
        let answer = compare(
            &mut session,
            json!({"kind":kind,"target":target,"aspects":[aspect]}),
            &mut BTreeSet::new(),
        );
        assert!(codes(&answer).contains(&"indexEmpty"), "{answer}");
    }
}

/// Restoring the defaults of a compact answer gives back what full detail says, for every row
/// type and every section.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_short_restores_every_section_from_its_defaults() {
    let mut seen = BTreeSet::new();
    let mut sources = files();
    sources.retain(|(path, _)| {
        !["web/package.json", "web/app.js", ".trellis/rules.toml"].contains(path)
    });
    sources.extend([
        // A declared package has its manifest as evidence, with proofs that only full detail has.
        (
            "web/package.json",
            "{\"name\":\"web\",\"dependencies\":{\"react\":\"^19.0.0\"}}\n",
        ),
        (
            "web/app.js",
            "import './missing.js';\nimport 'node:fs';\nimport 'react';\nimport {util} from './util.js';\n\
             export async function load() { await fetch('/health'); await fetch('/missing'); util(); }\n",
        ),
        ("web/app.test.js", "import {util} from './util.js';\ntest('u', () => { util(); });\n"),
        ("loose/free.js", "import {util} from '../web/util.js';\nexport function free() { util(); }\n"),
        (
            ".trellis/rules.toml",
            "version = 1\n\
             [layers.server]\napp = \"srv\"\norder = 1\npaths = [\"src/**\", \"tests/**\"]\n\
             [layers.web]\napp = \"web\"\norder = 2\npaths = [\"web/app.js\", \"web/app.test.js\"]\n\
             [layers.util]\napp = \"web\"\norder = 3\npaths = [\"web/util.js\"]\n",
        ),
    ]);
    let checkout = Checkout::with_files(&sources).await;
    let mut session = checkout.session();
    for (kind, target, aspects) in [
        (
            "workspace",
            ".",
            &["declaration", "rules", "endpoints", "metrics", "structure"][..],
        ),
        (
            "directory",
            "web",
            &[
                "declaration",
                "references",
                "rules",
                "endpoints",
                "metrics",
                "structure",
            ],
        ),
        (
            "file",
            "web/app.js",
            &[
                "declaration",
                "references",
                "rules",
                "endpoints",
                "source",
                "metrics",
            ],
        ),
        ("file", "web/util.js", &["references", "rules"]),
        ("layer", "util", &["declaration", "references", "rules"]),
        (
            "app",
            "web",
            &["declaration", "references", "rules", "structure"],
        ),
        ("rule", "$layers", &["rules"]),
        (
            "symbol",
            "src/lib.rs::target",
            &["declaration", "callers", "rules", "source"],
        ),
        ("symbol", "src/lib.rs::caller", &["callees"]),
        (
            "endpoint",
            "GET /health",
            &["declaration", "callers", "callees", "rules"],
        ),
    ] {
        for aspect in aspects {
            let answer = compare(
                &mut session,
                json!({"kind":kind,"target":target,"aspects":[aspect],"limit":50}),
                &mut seen,
            );
            // The packages its rows name, a declared one with its manifest.
            if *aspect == "structure" {
                let packages =
                    &section(&answer, "structure")["meta"]["structure"]["externalPackages"];
                assert!(
                    packages.to_string().contains("web/package.json"),
                    "{answer}"
                );
            }
        }
    }
    // Producer calls and references, which only a semantic import gives.
    let ReferenceCheckout {
        temp,
        identity,
        topology,
        ..
    } = ReferenceCheckout::publish_expanded(true, 5, 3);
    let checkout = Checkout::published(temp, identity, topology).await;
    let mut session = checkout.session();
    for (target, aspect) in [
        ("src/endpoint.rs::target", "callers"),
        ("src/lib.rs::caller", "callees"),
    ] {
        compare(
            &mut session,
            json!({"kind":"symbol","target":target,"aspects":[aspect],"limit":50}),
            &mut seen,
        );
    }
    let missing: Vec<_> = TAGS.iter().filter(|tag| !seen.contains(**tag)).collect();
    assert!(missing.is_empty(), "never compared: {missing:?}");
}

/// #1946: the callers of a method that dispatches say how many unproven sites a current
/// binding ties to it, to another method, or to nothing, in both detail modes. Every page counts
/// the whole list (#1972), and those that may call another method come last.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_short_unproven_callers_are_split_by_binding() {
    use trellis::semantic_evidence::{Dispatch, Language, Resolution};
    let python = [
        (
            "defs.py",
            "class Base:\n    def update(self):\n        pass\n\n\nclass Other:\n    def update(self):\n        pass\n",
        ),
        (
            "calls.py",
            "def a_here(x):\n    x.update()\n\n\ndef b_elsewhere(x):\n    x.update()\n\n\ndef c_unbound(x):\n    x.update()\n\n\ndef d_here(x):\n    x.update()\n\n\ndef e_outside(x):\n    x.update()\n",
        ),
    ];
    let typescript = [
        (
            "defs.ts",
            "export class Base { update() {} }\nexport class Other { update() {} }\n",
        ),
        (
            "calls.ts",
            "function a_here(x) { x.update(); }\nfunction b_elsewhere(x) { x.update(); }\nfunction c_unbound(x) { x.update(); }\nfunction d_here(x) { x.update(); }\nfunction e_outside(x) { x.update(); }\n",
        ),
    ];
    for (language, files, dispatch, library) in [
        (
            Language::Python,
            python,
            Dispatch::Dynamic,
            "scip-python python requests 2.32.0 `requests.sessions`/Session#update().",
        ),
        (
            Language::Typescript,
            typescript,
            Dispatch::Unknown,
            "scip-typescript npm library 1.0.0 lib/`session.d.ts`/Session#update().",
        ),
    ] {
        let mut spec = Spec::new(&files);
        spec.languages = vec![language];
        for (caller, target) in [
            ("a_here", "Base.update"),
            ("b_elsewhere", "Other.update"),
            ("d_here", "Base.update"),
        ] {
            let mut binding = bind(caller, 0, target);
            binding.dispatch = dispatch;
            spec.bindings.push(binding);
        }
        // Proven to call a library's method: left out (#1638) and in no count.
        spec.external_symbol = library.into();
        let mut outside = bind("e_outside", 0, "");
        outside.resolution = Resolution::External;
        outside.dispatch = Dispatch::Unknown;
        outside.target = None;
        spec.bindings.push(outside);
        let target = format!("{}::Base::update", files[0].0);
        let ask = json!({"kind":"symbol","target":target,"aspects":["callers"]});
        let split = json!({"pointsHere":2,"pointsElsewhere":1,"noTarget":1});

        let checkout = published(&spec).await;
        let mut session = checkout.session();
        let answer = compare(&mut session, ask.clone(), &mut BTreeSet::new());
        let summary = completeness(section(&answer, "callers"));
        assert_ne!(summary["status"], "complete", "{answer}");
        assert_eq!(summary["boundSites"], 0, "{answer}");
        assert_eq!(summary["unprovenSites"], 4, "{answer}");
        assert_eq!(summary["unprovenBindings"], split, "{answer}");
        assert_eq!(summary["pointsElsewhereOmitted"], 1, "{answer}");

        // Pages of one caller: each counts them all.
        let mut arguments = ask.clone();
        arguments["limit"] = json!(1);
        let mut found = Vec::new();
        for offset in 0..4 {
            arguments["offset"] = json!(offset);
            let page = compare(&mut session, arguments.clone(), &mut BTreeSet::new());
            arguments["expectedBasis"] = page["basis"].clone();
            let callers = section(&page, "callers");
            let summary = completeness(callers);
            assert_eq!(summary["unprovenBindings"], split, "{page}");
            assert_eq!(summary["pointsElsewhereOmitted"], 1, "{page}");
            assert_eq!(summary["status"], "listed", "{page}");
            found.push(expanded_rows(callers)[0]["row"]["bindingMatch"].clone());
        }
        assert_eq!(
            found,
            ["pointsHere", "pointsHere", "noTarget", "pointsElsewhere"]
        );

        // No callee has the split.
        let caller = json!({"kind":"symbol","target":format!("{}::c_unbound", files[1].0),
            "aspects":["callees"]});
        let answer = compare(&mut session, caller, &mut BTreeSet::new());
        let summary = completeness(section(&answer, "callees"));
        assert_eq!(summary["unprovenSites"], 1, "{answer}");
        assert!(summary.get("unprovenBindings").is_none(), "{answer}");

        // Every binding out of date: what it names is no longer said.
        spec.requested_version = "v2".into();
        let checkout = published(&spec).await;
        let answer = compare(&mut checkout.session(), ask, &mut BTreeSet::new());
        let summary = completeness(section(&answer, "callers"));
        assert_eq!(summary["unprovenSites"], 5, "{answer}");
        assert_eq!(
            summary["unprovenBindings"],
            json!({"noTarget":1,"stale":4}),
            "{answer}"
        );
        // #2046: none of them was a direct call of it.
        assert!(summary.get("boundBefore").is_none(), "{answer}");
    }
}

/// #2046: evidence that was never current for this index can resolve a call directly. It counts
/// as resolved before, although no answer ever proved it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_that_no_answer_proved_can_be_resolved_before() {
    let files = [(
        "a.rs",
        "fn target() {}\nfn a() { target(); }\nfn b() { target(); }\n",
    )];
    let mut spec = Spec::new(&files);
    spec.bindings = vec![bind("a", 0, "target")];
    spec.requested_version = "v2".into();
    let checkout = published(&spec).await;
    let ask = json!({"kind":"symbol","target":"a.rs::target","aspects":["callers"]});
    let answer = compare(&mut checkout.session(), ask, &mut BTreeSet::new());
    let summary = completeness(section(&answer, "callers"));
    assert_eq!(summary["boundSites"], 0, "{answer}");
    assert_eq!(summary["boundBefore"], 1, "{answer}");
    assert_eq!(summary["unprovenSites"], 2, "{answer}");
    assert_ne!(summary["status"], "complete", "{answer}");
}

/// Every way a section is partial today, and the code that says why.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_short_every_incomplete_answer_says_why() {
    let macros = "macro_rules! wrap { ($($t:tt)*) => { $($t)* }; }\n";
    let hidden = format!("{macros}fn hides() {{ wrap!(helper()); }}\n");
    let text = "fn says() { let _ = relay!(\"read failed\"); }\n".to_owned();
    // The file it includes is not in the snapshot, and could hold a caller.
    let output =
        "fn built() { let _ = include!(concat!(env!(\"OUT_DIR\"), \"/x.rs\")); }\n".to_owned();
    let beside = format!("{output}fn says() {{ let _ = relay!(\"helper failed\"); }}\n");
    let blocked = format!("{output}{hidden}");
    let missing = "include!(concat!(env!(\"OUT_DIR\"), \"/none.rs\"));\nfn other() {}\n";
    // The callers of `helper`: what is off, the list's status and its reasons.
    for (name, extra, bound, status, expected) in [
        ("proved", None, true, "complete", vec![]),
        ("unbound", None, false, "listed", vec!["unprovenSites"]),
        (
            "name in a macro",
            Some(&hidden),
            true,
            "gaps",
            vec!["unprovenMentions"],
        ),
        (
            "a macro's text",
            Some(&text),
            true,
            "listed",
            vec!["macroText"],
        ),
        (
            "an unverified include",
            Some(&output),
            true,
            "listed",
            vec!["unverifiedInclude"],
        ),
        (
            "an unverified include and a name in a string",
            Some(&beside),
            true,
            "listed",
            vec!["gapCandidates", "unverifiedInclude"],
        ),
        (
            "an unverified include and a name in a macro",
            Some(&blocked),
            true,
            "gaps",
            vec!["unprovenMentions", "unverifiedInclude"],
        ),
        (
            "both",
            Some(&hidden),
            false,
            "gaps",
            vec!["unprovenMentions", "unprovenSites"],
        ),
    ] {
        let mut sources = vec![("a.rs", "fn run() { helper(); }\nfn helper() {}\n")];
        if let Some(extra) = extra {
            sources.push(("b.rs", extra.as_str()));
        }
        let mut spec = Spec::new(&sources);
        if bound {
            spec.bindings = vec![bind("run", 0, "helper")];
        }
        let checkout = published(&spec).await;
        let answer = compare(
            &mut checkout.session(),
            json!({"kind":"symbol","target":"a.rs::helper","aspects":["callers"]}),
            &mut BTreeSet::new(),
        );
        let callers = section(&answer, "callers");
        let summary = completeness(callers);
        assert_eq!(summary["status"], status, "{name}: {answer}");
        assert_eq!(reasons(callers), expected, "{name}: {answer}");
        assert!(codes(&answer).is_empty(), "{name}: {answer}");
        // Each reason's count has a field.
        for reason in expected {
            let count = match reason {
                "gapCandidates" => "gapCandidateCount",
                "unverifiedInclude" => "unverifiedIncludes",
                reason => reason,
            };
            assert_eq!(summary[count], 1, "{name}: {answer}");
        }
        // #1946: split only when a site is unproven.
        let bindings = completeness(section(&answer, "callers")).get("unprovenBindings");
        assert_eq!(
            bindings,
            (!bound).then_some(&json!({"noTarget":1})),
            "{name}"
        );
    }
    let checkout = published(&Spec::syntax_only(&[
        ("src/lib.rs", missing),
        ("src/a.rs", "pub fn helper() {}\n"),
    ]))
    .await;
    let answer = compare(
        &mut checkout.session(),
        json!({"kind":"symbol","target":"src/a.rs::helper","aspects":["callers"]}),
        &mut BTreeSet::new(),
    );
    let callers = section(&answer, "callers");
    assert_eq!(completeness(callers)["status"], "gaps", "{answer}");
    assert!(reasons(callers).contains(&"unreadSource"), "{answer}");
    // #2154: a compact answer names the file; a full one has `gaps`.
    // Both say that a text search finds no further call.
    for detail in ["compact", "full"] {
        let answer = checkout
            .session()
            .explore(json!({"schemaVersion":1,"kind":"symbol",
            "target":"src/a.rs::helper","aspects":["callers"],"detail":detail}));
        let meta = &section(&answer, "callers")["meta"];
        let (summary, places) = if detail == "compact" {
            let place = json!([{"path":"src/lib.rs","line":1,"kind":"include"}]);
            (&meta["completeness"], Some(place))
        } else {
            (&meta["native"]["incoming"]["completeness"], None)
        };
        assert_eq!(summary["callsInText"], "accounted", "{answer}");
        assert_eq!(summary.get("unreadPlaces"), places.as_ref(), "{answer}");
        assert!(summary.get("unreadPlacesMore").is_none(), "{answer}");
    }

    // A callee list whose own body has unmeasured source, and what always is observed only.
    let sources = [
        (
            "Cargo.toml",
            "[package]\nname = \"srv\"\nversion = \"0.1.0\"\n",
        ),
        ("src/lib.rs", hidden.as_str()),
        ("src/main.rs", "fn main() {}\n"),
        ("web/bad.js", "const broken = ;\n"),
        (
            ".trellis/rules.toml",
            "version = 1\n[layers.code]\norder = 1\npaths = [\"src/**\"]\n",
        ),
    ];
    let checkout = Checkout::with_files(&sources).await;
    let mut session = checkout.session();
    let routes = Checkout::with_files(&files()).await;
    let mut routes = routes.session();
    let mut missing = Vec::new();
    for (kind, target, aspect, code) in [
        ("symbol", "src/lib.rs::hides", "callees", "unmeasuredSource"),
        ("file", "src/lib.rs", "references", "unmeasuredSource"),
        ("file", "web/bad.js", "metrics", "unmeasuredSource"),
        ("file", "web/bad.js", "declaration", "coverageIncomplete"),
        ("workspace", ".", "metrics", "unmeasuredSource"),
        ("file", "src/lib.rs", "metrics", "observedOnly"),
        ("file", "src/lib.rs", "rules", "observedOnly"),
        ("file", "src/lib.rs", "endpoints", "observedOnly"),
        ("workspace", ".", "declaration", "unmeasuredSource"),
        ("workspace", ".", "rules", "observedOnly"),
        ("endpoint", "GET /health", "declaration", "observedOnly"),
    ] {
        let session = if kind == "endpoint" {
            &mut routes
        } else {
            &mut session
        };
        let answer = compare(
            session,
            json!({"kind":kind,"target":target,"aspects":[aspect]}),
            &mut BTreeSet::new(),
        );
        let mut given = codes(&answer);
        if aspect == "callees" {
            given = reasons(section(&answer, aspect));
            assert_eq!(completeness(section(&answer, aspect))["status"], "gaps");
        } else {
            assert_eq!(answer["partial"], true, "{target} {aspect}: {answer}");
        }
        if !given.contains(&code) {
            missing.push(format!("{target} {aspect} lacks {code}: {answer}"));
        }
    }
    assert!(missing.is_empty(), "{}", missing.join("\n"));

    // `paths` that leave a relation no file to search (#1856).
    for (kind, target, aspect) in [
        ("symbol", "src/lib.rs::hides", "callers"),
        ("symbol", "src/lib.rs::hides", "callees"),
        ("file", "src/lib.rs", "references"),
        ("workspace", ".", "structure"),
    ] {
        let answer = compare(
            &mut session,
            json!({"kind":kind,"target":target,"aspects":[aspect],"paths":["nowhere/**"]}),
            &mut BTreeSet::new(),
        );
        if ["callers", "callees"].contains(&aspect) {
            assert_eq!(reasons(section(&answer, aspect)), ["noFileSelected"]);
            assert_eq!(completeness(section(&answer, aspect))["status"], "gaps");
            continue;
        }
        assert_eq!(answer["partial"], true, "{aspect}: {answer}");
        assert!(codes(&answer).contains(&"noFileSelected"), "{answer}");
        assert!(
            section(&answer, aspect)["meta"]
                .to_string()
                .contains("noFileSelected"),
            "{answer}"
        );
    }
}

/// #1941: an overview that leaves apps out still says that its semantic coverage is partial,
/// for which no other code speaks.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_short_a_cut_overview_says_that_coverage_is_partial() {
    let rules = "version = 1\n[apps.one]\nroots = [\"one\"]\n[apps.two]\nroots = [\"two\"]\n";
    let mut spec = Spec::new(&[
        ("one/lib.rs", "fn a() { b(); }\nfn b() {}\n"),
        ("two/lib.rs", "fn c() {}\n"),
        (".trellis/rules.toml", rules),
    ]);
    let partial = trellis::semantic_evidence::CoverageState::Partial;
    spec.states.insert("two/lib.rs".into(), partial);
    let checkout = published(&spec).await;
    let mut session = checkout.session();
    for (limit, truncated) in [(20, false), (1, true)] {
        let answer = compare(
            &mut session,
            json!({"kind":"workspace","target":".","aspects":["declaration"],"limit":limit}),
            &mut BTreeSet::new(),
        );
        assert_eq!(answer["partial"], true, "{answer}");
        assert_eq!(answer["truncated"] == true, truncated, "{answer}");
        assert_eq!(codes(&answer), ["coverageIncomplete"], "{answer}");
    }
}

/// What the checker could not judge has a code and its count, beside verdicts that are all
/// clear.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_short_counts_what_the_rules_did_not_judge() {
    let checkout = Checkout::with_files(&[
        ("web/package.json", "{\"name\":\"web\"}\n"),
        ("bad/package.json", "{\"name\": broken\n"),
        ("bad/x.js", "export const x = 1;\n"),
        ("web/util.js", "export function util() {}\n"),
        (
            "web/app.js",
            "import './gone.js';\nimport './lost.js';\nimport {util} from './util.js';\nutil();\n",
        ),
        (
            ".trellis/rules.toml",
            "version = 1\n[layers.util]\norder = 1\npaths = [\"web/util.js\"]\n\
             [[access_rules]]\nid = \"util\"\nselect = [{layer = \"util\"}]\n\
             allow_only_from = [\"web/**\"]\n",
        ),
    ])
    .await;
    let answer = compare(
        &mut checkout.session(),
        json!({"kind":"workspace","target":".","aspects":["rules"]}),
        &mut BTreeSet::new(),
    );
    let check = &section(&answer, "rules")["meta"]["rules"]["check"];
    assert_eq!(check["counts"]["deviates"], 0, "{answer}");
    assert!(check.get("limitations").is_none(), "{answer}");
    let warnings = answer["warnings"].as_array().unwrap();
    for warning in [
        json!({"code":"observedOnly"}),
        json!({"code":"unjudgedReferences","count":2}),
        json!({"code":"unreadManifests","count":1}),
    ] {
        assert!(warnings.contains(&warning), "{warning}: {answer}");
    }
    assert!(!codes(&answer).contains(&"unjudgedCalls"), "{answer}");
}

/// #1972: a file that includes a searched file with the name has its own reason and number, in
/// both details, also when nothing else is open. No other field counts it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_short_counts_the_files_that_include_the_name() {
    let mut spec = Spec::new(&[
        ("a.rs", "fn run() { helper(); }\nfn helper() {}\n"),
        ("b.rs", "fn b() { let _ = include!(\"c.rs\"); }\n"),
        ("c.rs", "fn c() { helper(); }\n"),
    ]);
    for (bound, expected) in [
        (vec![("run", 0)], vec!["unprovenSites", "included"]),
        (vec![("run", 0), ("c", 0)], vec!["included"]),
    ] {
        spec.bindings = bound
            .iter()
            .map(|(caller, nth)| bind(caller, *nth, "helper"))
            .collect();
        let checkout = published(&spec).await;
        let mut session = checkout.session();
        for detail in ["compact", "full"] {
            let answer = session.explore(json!({"schemaVersion":1,"kind":"symbol",
                "target":"a.rs::helper","aspects":["callers"],"detail":detail}));
            let callers = section(&answer, "callers");
            let summary = completeness(callers);
            assert_eq!(summary["status"], "listed", "{answer}");
            assert_eq!(reasons(callers), expected, "{answer}");
            assert_eq!(summary["included"], 1, "{answer}");
            assert!(summary.get("gapCandidateCount").is_none(), "{answer}");
        }
    }
}

/// Ten files spell the name only in a macro's strings: eight are listed, and the total is
/// there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_short_says_how_many_places_it_does_not_list() {
    let paths: Vec<String> = (0..10).map(|at| format!("s{at}.rs")).collect();
    let mut sources = vec![("a.rs", "fn run() { helper(); }\nfn helper() {}\n")];
    for path in &paths {
        sources.push((path, "fn says() { let _ = relay!(\"helper failed\"); }\n"));
    }
    let mut spec = Spec::new(&sources);
    spec.bindings = vec![bind("run", 0, "helper")];
    let checkout = published(&spec).await;
    let answer = compare(
        &mut checkout.session(),
        json!({"kind":"symbol","target":"a.rs::helper","aspects":["callers"]}),
        &mut BTreeSet::new(),
    );
    let summary = completeness(section(&answer, "callers"));
    assert_eq!(summary["gapCandidates"].as_array().unwrap().len(), 8);
    assert_eq!(summary["gapCandidateCount"], 10, "{answer}");
}

/// A compact answer that rests on evidence of an older revision says so on the rows and in a
/// code; one that is cut says where to go on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_short_shows_stale_and_truncated_answers() {
    let sources = [("a.rs", "fn run() { helper(); helper(); }\nfn helper() {}\n")];
    let mut spec = Spec::new(&sources);
    spec.bindings = vec![bind("run", 0, "helper"), bind("run", 1, "helper")];
    spec.requested_version = "v2".into();
    let checkout = published(&spec).await;
    let mut session = checkout.session();
    for (target, aspect) in [("a.rs::helper", "callers"), ("a.rs::run", "callees")] {
        let answer = compare(
            &mut session,
            json!({"kind":"symbol","target":target,"aspects":[aspect]}),
            &mut BTreeSet::new(),
        );
        assert!(codes(&answer).contains(&"staleEvidence"), "{answer}");
        for row in expanded_rows(section(&answer, aspect)) {
            assert_eq!(row["row"]["freshness"], "possiblyStale", "{row}");
        }
    }
    let answer = compare(
        &mut session,
        json!({"kind":"symbol","target":"a.rs::helper","aspects":["callers"],"limit":1}),
        &mut BTreeSet::new(),
    );
    assert_eq!(answer["truncated"], true, "{answer}");
    assert_eq!(answer["truncationReason"], "limit", "{answer}");
    let callers = section(&answer, "callers");
    assert_eq!(callers["page"]["nextOffset"], 1, "{callers}");
    assert_eq!(callers["page"]["total"], 2);
}

/// Which function handles an endpoint is only observed, so its call lists say so, whatever
/// else they report: the list of its handler's calls is never `complete` (#1972).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_short_endpoint_calls_say_that_the_handler_was_observed() {
    let mut calling = files();
    for (path, text) in &mut calling {
        if *path == "src/main.rs" {
            *text = "async fn health() { check(); }\nfn check() {}\nfn router() -> Router { Router::new().route(\"/health\", get(health)) }\nfn main() {}\n";
        }
    }
    let mut hidden = files();
    for (path, text) in &mut hidden {
        if *path == "src/main.rs" {
            *text = "macro_rules! wrap { ($($t:tt)*) => { $($t)* }; }\nasync fn health() { wrap!(check()); }\nfn check() {}\nfn router() -> Router { Router::new().route(\"/health\", get(health)) }\nfn main() {}\n";
        }
    }
    for (sources, status, expected) in [
        (files(), "listed", vec!["observedOnly"]),
        (calling, "listed", vec!["unprovenSites", "observedOnly"]),
        (hidden, "gaps", vec!["unmeasuredSource", "observedOnly"]),
    ] {
        let checkout = Checkout::with_files(&sources).await;
        let mut session = checkout.session();
        let mut ask = |aspect: &str, paths: Value| {
            compare(
                &mut session,
                json!({"kind":"endpoint","target":"GET /health","aspects":[aspect],"paths":paths}),
                &mut BTreeSet::new(),
            )
        };
        let answer = ask("callees", json!([]));
        assert_eq!(
            completeness(section(&answer, "callees"))["status"],
            status,
            "{answer}"
        );
        assert_eq!(reasons(section(&answer, "callees")), expected, "{answer}");
        assert_eq!(codes(&answer), ["syntaxOnly"], "{answer}");
        // A filter that leaves the handler out doesn't change that.
        let answer = ask("callees", json!(["nowhere/**"]));
        assert_eq!(
            reasons(section(&answer, "callees")),
            ["noFileSelected", "observedOnly"],
            "{answer}"
        );
        // The calls to the endpoint have no such status, and keep their labels.
        let answer = ask("callers", json!([]));
        assert_eq!(answer["partial"], true, "{answer}");
        assert!(codes(&answer).contains(&"observedOnly"), "{answer}");
        assert!(completeness(section(&answer, "callers")).is_null());
    }
}

/// The `source` of a file that `paths` leave out is not that of an empty file: its code says so.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_short_tells_a_file_left_out_from_an_empty_one() {
    let checkout = Checkout::with_files(&[("a.rs", "fn run() {}\n"), ("empty.rs", "")]).await;
    let mut session = checkout.session();
    for (target, paths, expected) in [
        (
            "a.rs",
            json!(["nowhere/**"]),
            json!({"path":"a.rs","totalLines":0}),
        ),
        (
            "empty.rs",
            json!([]),
            json!({"path":"empty.rs","totalLines":0}),
        ),
        ("a.rs", json!([]), json!({"path":"a.rs","totalLines":1})),
    ] {
        let answer = compare(
            &mut session,
            json!({"kind":"file","target":target,"aspects":["source"],"paths":paths}),
            &mut BTreeSet::new(),
        );
        assert_eq!(
            codes(&answer).contains(&"noFileSelected"),
            paths != json!([]),
            "{answer}"
        );
        assert_eq!(
            section(&answer, "source")["meta"]["source"],
            expected,
            "{answer}"
        );
    }
}

/// #1972: every page counts the whole list. One past the first that is read without
/// `expectedBasis` says so beside any other reason, whether rows follow it or not.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_short_a_later_page_says_that_its_basis_is_not_pinned() {
    let sources = [
        (
            "a.rs",
            "fn run() { helper(); helper(); helper(); }\nfn helper() {}\n",
        ),
        ("b.rs", "fn says() { let _ = relay!(\"helper failed\"); }\n"),
    ];
    let mut spec = Spec::new(&sources);
    spec.bindings = (0..3).map(|call| bind("run", call, "helper")).collect();
    let checkout = published(&spec).await;
    let mut session = checkout.session();
    for (target, aspect, other) in [
        ("a.rs::helper", "callers", vec!["gapCandidates"]),
        ("a.rs::run", "callees", vec![]),
    ] {
        let mut page = |offset: usize, basis: Option<&Value>| {
            let mut args = json!({"kind":"symbol","target":target,"aspects":[aspect],
                "offset":offset,"limit":1});
            if let Some(basis) = basis {
                args["expectedBasis"] = basis.clone();
            }
            compare(&mut session, args, &mut BTreeSet::new())
        };
        let first = page(0, None);
        assert_eq!(first["truncated"], true, "{first}");
        let status = if other.is_empty() {
            "complete"
        } else {
            "listed"
        };
        // The last offset is past the last call.
        for offset in 0..=3 {
            for basis in [None, Some(&first["basis"])] {
                let answer = page(offset, basis);
                let calls = section(&answer, aspect);
                let mut expected = other.clone();
                let unpinned = offset > 0 && basis.is_none();
                if unpinned {
                    expected.insert(0, "basisNotPinned");
                }
                assert_eq!(reasons(calls), expected, "{answer}");
                let summary = completeness(calls);
                assert_eq!(summary["status"], if unpinned { "gaps" } else { status });
                assert_eq!(summary["scope"], "nativeCalls", "{answer}");
                assert_eq!(summary["boundSites"], 3, "{answer}");
                assert!(codes(&answer).is_empty(), "{answer}");
            }
        }
    }
}

/// #1972: positions are the same in both detail modes, so a list can be read by turns.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_short_detail_can_change_between_two_pages_of_calls() {
    let ReferenceCheckout {
        temp,
        identity,
        topology,
        ..
    } = ReferenceCheckout::publish_expanded(true, 5, 3);
    let checkout = Checkout::published(temp, identity, topology).await;
    let mut session = checkout.session();
    for (target, aspect) in [
        ("src/endpoint.rs::target", "callers"),
        ("src/lib.rs::caller", "callees"),
    ] {
        let place = |row: &Value| {
            let line = [&row["row"]["line"], &row["row"]["lines"]["start"]]
                .into_iter()
                .find(|line| line.is_u64())
                .cloned();
            (row["type"].clone(), line)
        };
        let mut read = |detail: &str, offset: usize, limit: usize| {
            let answer = session.explore(json!({"schemaVersion":1,"kind":"symbol",
                "target":target,"aspects":[aspect],"detail":detail,"limit":limit,
                "offset":offset}));
            success(&answer);
            let page = section(&answer, aspect);
            let places: Vec<_> = expanded_rows(page).iter().map(place).collect();
            (places, page["page"]["nextOffset"].as_u64())
        };
        let (whole, next) = read("compact", 0, 50);
        assert!(whole.len() > 4 && next.is_none(), "{whole:?}");
        for limit in [1, 2, 4] {
            for first in [0, 1] {
                let (mut found, mut offset, mut turn) = (Vec::new(), Some(0), first);
                while let Some(at) = offset {
                    let detail = ["compact", "full"][turn % 2];
                    let (places, next) = read(detail, at as usize, limit);
                    found.extend(places);
                    (offset, turn) = (next, turn + 1);
                }
                assert_eq!(found, whole, "{aspect} {limit}");
            }
        }
    }
}

/// With several sections, only the ones with something to report carry labels, and the
/// envelope has them all.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_short_labels_name_the_section_they_are_about() {
    let checkout = Checkout::new().await;
    let mut session = checkout.session();
    let answer = session.explore(json!({"schemaVersion":1,"kind":"symbol",
        "target":"src/lib.rs::target","aspects":["declaration","callers"]}));
    success(&answer);
    // #1972: neither section sets it.
    assert!(answer.get("partial").is_none(), "{answer}");
    assert!(answer.get("catchingUp").is_none(), "{answer}");
    let declaration = section(&answer, "declaration");
    assert_eq!(
        declaration["meta"]["labels"],
        json!({"warnings":[{"code":"syntaxOnly"}]})
    );
    let labels = &section(&answer, "callers")["meta"]["labels"];
    assert_eq!(codes(labels), codes(&answer));
    // The sections that weren't asked for are one entry.
    assert_eq!(
        answer["data"]["omitted"],
        json!([{"reason":"not_requested","aspects":["callees","references","rules",
            "endpoints","source","metrics","structure"]}])
    );
}

/// #1783: a compact answer about a file that isn't indexed still says so, and unresolved sites
/// stay a row whose target is null.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_short_keeps_unindexed_files_and_unresolved_groups_visible() {
    let mut sources = files();
    sources.push(("web/lost.js", "import './missing.js';\n"));
    let checkout = Checkout::with_files(&sources).await;
    let mut session = checkout.session();
    let answer = compare(
        &mut session,
        json!({"kind":"file","target":"src/new.rs","aspects":["rules"]}),
        &mut BTreeSet::new(),
    );
    assert_eq!(
        answer["data"]["resolved"]["identity"],
        json!({"path":"src/new.rs","indexed":false}),
        "{answer}"
    );
    let answer = compare(
        &mut session,
        json!({"kind":"workspace","target":".","aspects":["structure"],"limit":50}),
        &mut BTreeSet::new(),
    );
    let unresolved = answer["data"]["sections"][0]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["row"].get("target") == Some(&Value::Null))
        .count();
    // `srv` and `web` each have an unresolved import.
    assert_eq!(unresolved, 2, "{answer}");
}

/// The example of #1852: a call in a macro's arguments or in a closure is marked wherever Trellis
/// lists it and names its function, and one outside has no new field.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_short_calls_in_macros_and_closures_are_marked() {
    let source = "pub struct Cart {\n    units: Vec<u32>,\n}\n\n\
        pub fn price(units: u32) -> u32 {\n    units * 3\n}\n\n\
        impl Cart {\n    pub fn direct(&self) -> u32 {\n        price(1)\n    }\n\n    \
        pub fn in_macro(&self) {\n        assert!(price(1) > 0);\n    }\n\n    \
        pub fn both(&self) {\n        price(2);\n        assert!(price(2) > 0);\n    }\n\n    \
        pub fn mixed(&self) {\n        price(3);\n        assert!(price(3) > 0);\n    }\n\n    \
        pub fn macros(&self) {\n        assert!(price(4) > 0);\n        assert!(price(4) > 1);\n    }\n\n    \
        pub fn total(&self) -> u32 {\n        \
        self.units.iter().map(|units| price(*units)).sum()\n    }\n}\n\n\
        pub static LATE: fn() = || {\n    price(3);\n};\n";
    let mut spec = Spec::new(&[("src/lib.rs", source)]);
    spec.bindings = vec![
        bind("direct", 0, "price"),
        bind("in_macro", 0, "price"),
        bind("both", 0, "price"),
        bind("both", 1, "price"),
        bind("mixed", 0, "price"),
        bind("mixed", 1, "price"),
        bind("macros", 0, "price"),
        bind("macros", 1, "price"),
        bind("anonymous#0", 0, "price"),
        bind("anonymous#1", 0, "price"),
    ];
    let checkout = published(&spec).await;
    let mut session = checkout.session();
    let marks = |rows: Vec<Value>| -> Vec<(String, &str)> {
        rows.into_iter()
            .map(|row| {
                let key = row["callerLookupKey"].as_str().unwrap_or_default();
                let marked: Vec<_> = ["inMacro", "inClosure"]
                    .into_iter()
                    .filter(|field| {
                        row.get(*field)
                            .inspect(|mark| assert_eq!(*mark, &json!(true), "{row}"))
                            .is_some()
                    })
                    .collect();
                assert!(marked.len() < 2, "{row}");
                let mark = marked.first().copied().unwrap_or_default();
                (key.replace("src/lib.rs::Cart::", ""), mark)
            })
            .collect()
    };
    let answer = session.explore(json!({"schemaVersion":1,"kind":"symbol",
        "target":"src/lib.rs::price","aspects":["callers"],"limit":50}));
    let mut listed = marks(rows(section(&answer, "callers"), "incoming_call"));
    // No named function holds a static's closure, so its row keeps the closure's own ID.
    let (late, mark) = listed.pop().unwrap();
    assert!(late.starts_with("sid:"), "{late}");
    assert_eq!(mark, "inClosure");
    let expected = [
        ("direct", ""),
        ("in_macro", "inMacro"),
        ("both", ""),
        ("both", "inMacro"),
        ("mixed", ""),
        ("mixed", "inMacro"),
        ("macros", "inMacro"),
        ("macros", "inMacro"),
        ("total", "inClosure"),
    ];
    assert_eq!(listed, expected.map(|(name, mark)| (name.to_owned(), mark)));
    // No call names a closure, so the callers of one are never the whole answer.
    let answer = compare(
        &mut session,
        json!({"kind":"symbol","target":late,"aspects":["callers"]}),
        &mut BTreeSet::new(),
    );
    assert_eq!(reasons(section(&answer, "callers")), ["closureTarget"]);
    for detail in ["compact", "full"] {
        for (caller, expected) in [
            ("both", vec!["", "inMacro"]),
            ("total", vec!["", "", "", "inClosure"]),
        ] {
            let answer = session.explore(json!({"schemaVersion":1,"kind":"symbol",
                "target":format!("src/lib.rs::Cart::{caller}"),"aspects":["callees"],
                "detail":detail}));
            let listed = marks(rows(section(&answer, "callees"), "outgoing_call"));
            let mut marked: Vec<_> = listed.into_iter().map(|(_, mark)| mark).collect();
            marked.sort_unstable();
            assert_eq!(marked, expected, "{caller} {detail}");
        }
    }
}

/// A class's own calls are listed, unproven, and its closure's are left out: every page of a
/// compact answer says both, and a later page read alone also that it isn't pinned.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_short_says_that_closure_calls_are_left_out() {
    let mut spec = Spec::new(&[(
        "A.java",
        "class A {\n  static int target() { return 1; }\n  int x = target();\n  int y = target();\n  \
         Runnable run = () -> target();\n}\n",
    )]);
    spec.languages = vec![trellis::semantic_evidence::Language::Java];
    let checkout = published(&spec).await;
    let mut session = checkout.session();
    for (offset, limit) in [(0, 20), (0, 1), (1, 20)] {
        let answer = compare(
            &mut session,
            json!({"kind":"symbol","target":"A.java::A","aspects":["callees"],
                "offset":offset,"limit":limit}),
            &mut BTreeSet::new(),
        );
        let callees = section(&answer, "callees");
        let mut expected = vec!["closureCallsLeftOut", "unprovenSites"];
        if offset > 0 {
            expected.insert(1, "basisNotPinned");
        }
        assert_eq!(reasons(callees), expected, "{answer}");
        let summary = completeness(callees);
        assert_eq!(summary["status"], "gaps", "{answer}");
        assert_eq!(summary["unprovenSites"], 2, "{answer}");
        assert_eq!(summary["closureCallsLeftOut"], 1, "{answer}");
    }
}

/// The bytes of the text a `--text-results` client shows, as its relay writes it.
fn text(answer: &Value) -> usize {
    answer.to_string().len()
}

/// Follow `nextOffset` from the start, checking each page's bytes, and return every row.
fn follow(session: &mut Session, mut arguments: Value) -> Vec<Value> {
    arguments["schemaVersion"] = json!(1);
    let mut all = Vec::new();
    arguments["offset"] = json!(0);
    loop {
        if !all.is_empty() && arguments.get("expectedBasis").is_none() {
            panic!("a continuation needs its basis");
        }
        let answer = session.explore(arguments.clone());
        success(&answer);
        explained(&answer);
        arguments["expectedBasis"] = answer["basis"].clone();
        let page = &answer["data"]["sections"][0];
        let rows = typed_rows(page);
        assert!(
            text(&answer) <= 10_240 || rows.len() <= 1,
            "{} rows in {} bytes",
            rows.len(),
            text(&answer)
        );
        all.extend(expanded_rows(page));
        let next = &page["page"]["nextOffset"];
        // The positions of the rows only full detail has count too (#1957).
        let left_out = explore_restore::left_out(page);
        if next.is_null() {
            assert_eq!(page["page"]["total"], all.len() + left_out);
            return all;
        }
        assert!(!rows.is_empty(), "{answer}");
        assert!(
            *next == all.len() || *next == all.len() + left_out,
            "{answer}"
        );
        arguments["offset"] = next.clone();
    }
}

/// With `--text-results` no compact page passes 10,240 bytes, and following `nextOffset`
/// gives the default mode's rows, each once and in order.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_short_text_pages_fit_and_reach_every_row() {
    let checkout = crate::explore_row_bytes::checkout().await;
    let mut wide = checkout.session();
    let mut narrow = checkout.text_session();
    // The marker, a value only one page's rows share and a next call's pin are facts of the
    // page.
    let facts = |rows: Vec<Value>| -> Vec<Value> {
        rows.into_iter()
            .map(|mut row| {
                strip(
                    &mut row,
                    &["list", "sourceSetId", "language", "expectedBasis"],
                );
                row
            })
            .collect()
    };
    let mut cut = 0;
    for (kind, target, aspect) in [
        (
            "symbol",
            "src/call_selection.rs::call_disposition",
            "callers",
        ),
        ("symbol", "src/call_selection.rs::classify_all", "callees"),
        ("file", "src/call_selection.rs", "references"),
        ("file", "src/graph_read/hub.rs", "source"),
        ("directory", "src/graph_read", "declaration"),
        ("directory", "src/graph_read", "rules"),
        ("directory", "src/graph_read", "metrics"),
    ] {
        let arguments = json!({"kind":kind,"target":target,"aspects":[aspect],"limit":50});
        let mut first = arguments.clone();
        first["schemaVersion"] = json!(1);
        cut += usize::from(text(&wide.explore(first)) > 10_240);
        let expected = facts(follow_any(&mut wide, arguments.clone()));
        assert!(!expected.is_empty(), "{target} {aspect}");
        assert_eq!(
            facts(follow(&mut narrow, arguments)),
            expected,
            "{target} {aspect}"
        );
    }
    assert!(cut > 0, "every page already fits");
    // An answer with several sections fits as a whole, and each goes on where it stopped.
    for (kind, target) in [
        ("symbol", "src/call_selection.rs::classify_all"),
        ("file", "src/call_selection.rs"),
        ("directory", "src/graph_read"),
    ] {
        let answer = narrow.explore(json!({"schemaVersion":1,"kind":kind,"target":target,
            "limit":50}));
        success(&answer);
        explained(&answer);
        assert!(text(&answer) <= 10_240, "{target}: {} bytes", text(&answer));
        for page in answer["data"]["sections"].as_array().unwrap() {
            let count = page["rows"].as_array().unwrap().len();
            let next = &page["page"]["nextOffset"];
            let left_out = explore_restore::left_out(page);
            assert!(
                next.is_null() || *next == count || *next == count + left_out,
                "{page}"
            );
            if next.is_null() {
                assert_eq!(page["page"]["total"], count + left_out, "{page}");
            }
        }
    }
    // The mode changes nothing in full detail.
    let arguments = json!({"schemaVersion":1,"kind":"symbol",
        "target":"src/call_selection.rs::call_disposition","aspects":["callers"],
        "detail":"full","limit":50});
    let mut full = narrow.explore(arguments.clone());
    let default = wide.explore(arguments);
    full["requestId"] = default["requestId"].clone();
    assert_eq!(full, default);
}

/// With `--text-results` a row larger than the page is a page of its own, and a list of
/// candidates pages like rows.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_short_text_pages_take_a_large_row_and_page_candidates() {
    let long = format!("// {}\nfn after() {{}}\n", "x".repeat(12_000));
    let folder = "deep/".repeat(30);
    let same: Vec<String> = (0..50).map(|at| format!("{folder}m{at:02}.rs")).collect();
    let mut sources = vec![("src/long.rs", long.as_str())];
    sources.extend(same.iter().map(|path| (path.as_str(), "fn twin() {}\n")));
    let checkout = published(&Spec::syntax_only(&sources)).await;
    let mut session = checkout.text_session();
    let mut arguments = json!({"schemaVersion":1,"kind":"file","target":"src/long.rs",
        "aspects":["source"],"limit":50});
    let answer = session.explore(arguments.clone());
    success(&answer);
    assert!(text(&answer) > 10_240, "{} bytes", text(&answer));
    let page = section(&answer, "source");
    assert_eq!(page["rows"].as_array().unwrap().len(), 1);
    assert_eq!(page["page"]["nextOffset"], 1, "{page}");
    assert_eq!(answer["truncated"], true);
    arguments["kind"] = json!("file");
    let rows = follow(&mut session, arguments);
    assert_eq!(rows.len(), 2);

    let mut seen = Vec::new();
    let mut arguments = json!({"schemaVersion":1,"kind":"symbol","target":"twin",
        "aspects":["declaration"],"limit":50});
    loop {
        arguments["offset"] = json!(seen.len());
        let answer = session.explore(arguments.clone());
        success(&answer);
        assert!(text(&answer) <= 10_240, "{} bytes", text(&answer));
        arguments["expectedBasis"] = answer["basis"].clone();
        let candidates = answer["data"]["candidates"].as_array().unwrap();
        assert!(!candidates.is_empty(), "{answer}");
        seen.extend(candidates.iter().map(|row| row["lookupKey"].clone()));
        let next = &answer["data"]["page"]["nextOffset"];
        if next.is_null() {
            break;
        }
        assert_eq!(*next, seen.len(), "{answer}");
        assert_eq!(answer["truncationReason"], "response_bytes", "{answer}");
    }
    let expected: Vec<_> = same
        .iter()
        .map(|path| json!(format!("{path}::twin")))
        .collect();
    assert_eq!(seen, expected);
}

/// As [`follow`], without the page bound.
fn follow_any(session: &mut Session, mut arguments: Value) -> Vec<Value> {
    arguments["schemaVersion"] = json!(1);
    let mut all = Vec::new();
    arguments["offset"] = json!(0);
    loop {
        let answer = session.explore(arguments.clone());
        success(&answer);
        arguments["expectedBasis"] = answer["basis"].clone();
        let page = &answer["data"]["sections"][0];
        all.extend(expanded_rows(page));
        arguments["offset"] = page["page"]["nextOffset"].clone();
        if arguments["offset"].is_null() {
            return all;
        }
    }
}

fn strip(value: &mut Value, fields: &[&str]) {
    match value {
        Value::Object(map) => {
            let kept: Map<String, Value> = std::mem::take(map)
                .into_iter()
                .filter(|(field, _)| !fields.contains(&field.as_str()))
                .collect();
            *map = kept;
            map.values_mut().for_each(|value| strip(value, fields));
        }
        Value::Array(items) => items.iter_mut().for_each(|item| strip(item, fields)),
        _ => {}
    }
}
