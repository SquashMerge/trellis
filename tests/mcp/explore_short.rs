#![cfg(feature = "test-support")]
//! #1852: a compact Explore answer says what the full one says, in fewer bytes: the same rows
//! and counts, every sign of incompleteness as a code, and a page that fits a text client.
use crate::explore_catalog::{
    Checkout, Session, codes, completeness, expanded_rows, files, rows, section, success,
    typed_rows,
};
use crate::graph_fixtures::{Publisher, Spec, bind};
use crate::graph_query_store::ReferenceCheckout;
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use trellis::{
    mcp::catalog::ToolSet,
    store::topology::{TopologyRoots, WorkspaceIdentity},
};

/// Every row tag an Explore section can hold.
const TAGS: [&str; 26] = [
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

fn quiet(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(text) => ["fresh", "none", "resolved"].contains(&text.as_str()),
        Value::Array(items) => items.is_empty(),
        Value::Object(fields) => fields.values().all(quiet),
        _ => false,
    }
}

/// Every field of the full value is in the compact one, or is quiet, or is one the contract
/// moves to full detail; and the compact one adds none but those `added`.
fn same(compact: &Value, full: &Value, moved: &[&str], added: &[&str], at: &str) {
    match (compact, full) {
        (Value::Object(short), Value::Object(whole)) => {
            for (field, value) in whole {
                let at = format!("{at}/{field}");
                match short.get(field) {
                    Some(kept) => same(kept, value, moved, added, &at),
                    None => assert!(
                        quiet(value) || moved.contains(&field.as_str()),
                        "{at} is missing: {value}"
                    ),
                }
            }
            for (field, value) in short {
                assert!(
                    whole.contains_key(field) || added.contains(&field.as_str()),
                    "{at}/{field} is not in full detail: {value}"
                );
            }
        }
        (Value::Array(short), Value::Array(whole)) => {
            assert_eq!(short.len(), whole.len(), "{at}");
            for (index, (short, whole)) in short.iter().zip(whole).enumerate() {
                same(short, whole, moved, added, &format!("{at}/{index}"));
            }
        }
        _ => assert_eq!(compact, full, "{at}"),
    }
}

/// Values a compact row must give, quiet ones by their absence.
fn gives(compact: &Value, fields: &[(&str, &Value)]) {
    for (field, value) in fields {
        match compact.get(*field) {
            Some(kept) => assert_eq!(&kept, value, "{field}: {compact}"),
            None => assert!(quiet(value), "{field} should be {value}: {compact}"),
        }
    }
}

/// One compact row, its defaults restored, against the full row at the same place.
fn same_row(short: &Value, whole: &Value, full: &Value, compact: &Value) {
    assert_eq!(short["type"], whole["type"]);
    let tag = short["type"].as_str().unwrap();
    let (row, detail) = (&short["row"], &whole["row"]);
    // Every keyed row names its source set in full detail; a page of one set does not.
    if let Some(set) = row.get("sourceSetId") {
        assert_eq!(set, &sets(whole)[0], "{row}");
    }
    let documents = &full["meta"]["native"]["documents"];
    let document = |doc: &Value| -> Value {
        doc.as_u64().map_or(Value::Null, |index| {
            documents[index as usize]["document"].clone()
        })
    };
    let status = ["evidenceTier", "freshness"];
    match tag {
        "incoming_call" | "outgoing_call" => {
            let place = document(&detail["doc"]);
            if row.get("path").is_none() {
                let path = place["path"].as_str().unwrap();
                let key = row["callerLookupKey"].as_str().unwrap();
                assert!(key.starts_with(&format!("{path}::")), "{row}");
            } else {
                assert_eq!(row["path"], place["path"]);
            }
            let mut expected = vec![("line", &detail["lines"]["start"])];
            if detail["calleeTextTruncated"] == true {
                expected.push(("calleeTextTruncated", &detail["calleeTextTruncated"]));
            }
            for field in [
                "calleeText",
                "callerRole",
                "bindingMatch",
                "disposition",
                "boundaryReason",
                "evidenceTier",
                "freshness",
                "inMacro",
                "list",
            ] {
                expected.push((field, &detail[field]));
            }
            gives(row, &expected);
            // The section's root is the resolved target, so a call bound to it names none.
            if tag == "outgoing_call" && detail["targetId"].is_string() {
                assert_eq!(row["target"]["syntaxId"], detail["targetId"], "{row}");
            }
            if let Some(hints) = row.get("nativeCandidates") {
                assert_eq!(hints["omitted"], detail["nativeCandidates"]["omitted"]);
            }
        }
        "producerCalls" => {
            let mut expected = vec![("line", &detail["lines"]["start"])];
            for field in ["calleeText", "callerRole", "origin", "use", "inMacro"] {
                expected.push((field, &detail[field]));
            }
            for field in status {
                expected.push((field, &detail[field]));
            }
            gives(row, &expected);
            if tag == "producerCalls" && row.get("inMacro").is_none() {
                assert_eq!(row["expansion"]["origin"], detail["expansion"]["origin"]);
            }
        }
        "declaration" => {
            let (value, detail) = (&row["value"], &detail["value"]);
            assert_eq!(row["path"], document(&detail["doc"])["path"], "{row}");
            for field in ["name", "kind", "role"] {
                assert_eq!(value["declaration"][field], detail["declaration"][field]);
            }
            gives(
                value,
                &[
                    ("stableLookupKey", &detail["stableLookupKey"]),
                    ("lines", &detail["lines"]),
                    ("evidenceTier", &detail["evidence"]["evidenceTier"]),
                    ("freshness", &detail["evidence"]["freshness"]),
                ],
            );
        }
        "membership" => gives(
            row,
            &[
                ("path", &detail["document"]["path"]),
                ("app", &detail["app"]["app"]["name"]),
                ("layer", &detail["layer"]["name"]),
            ],
        ),
        "metric" => {
            let mut expected = vec![("path", &detail["path"])];
            for field in [
                "name",
                "kind",
                "role",
                "cognitive",
                "cyclomatic",
                "loc",
                "parameters",
            ] {
                if let Some(value) = detail.get(field) {
                    expected.push((field, value));
                }
            }
            let metric = full["meta"]["metrics"]["metric"].as_str().unwrap();
            expected.push((metric, &detail["value"]));
            gives(row, &expected);
            assert!(row["lookupKey"].is_string() && row["lines"].is_object());
        }
        "source_line" => {
            gives(
                row,
                &[
                    ("line", &detail["startLine"]),
                    ("text", &detail["text"]),
                    ("evidenceTier", &detail["evidence"]["evidenceTier"]),
                ],
            );
            assert_eq!(compact["meta"]["source"]["path"], detail["path"]);
        }
        "language" => {
            assert_eq!(row["coverage"], detail["coverage"]);
            for field in ["available", "freshness", "documentStatus"] {
                gives(&row["semantic"], &[(field, &detail["semantic"][field])]);
            }
        }
        "app" => same(
            row,
            detail,
            &["identity", "id", "source", "evidence", "contentHash"],
            &[],
            tag,
        ),
        "configured_dependency" => gives(
            row,
            &[
                ("source", &detail["source"]["name"]),
                ("destination", &detail["destination"]["name"]),
                ("sourceApp", &detail["sourceApp"]["ordinal"]),
                ("destinationApp", &detail["destinationApp"]["ordinal"]),
            ],
        ),
        "governance" => {
            same(
                &row["paths"],
                &detail["paths"],
                &["sourceSetId", "language"],
                &[],
                tag,
            );
        }
        "rule_instance" | "rule_test_only" => same_rule(row, detail),
        "reference_production" | "reference_test" | "observed_user" | "reference_unresolved" => {
            same_edge(tag, row, detail);
        }
        _ => same(
            row,
            detail,
            &[
                // Moved to full detail, or named by the page: one source set, the resolved
                // endpoint, a key beside a syntax ID, a path beside a module ID.
                "sourceSetId",
                "language",
                "endpoint",
                "syntaxId",
                "sid",
                "revisionId",
                "provenanceId",
                "contentHash",
                "nativeRevisionId",
                "dependencyHash",
            ],
            &["freshness"],
            tag,
        ),
    }
}

fn same_rule(row: &Value, detail: &Value) {
    let mut expected = Vec::new();
    for field in [
        "rule",
        "status",
        "sourceLayer",
        "destinationLayer",
        "unresolved",
        "exception",
        "count",
        "nextCall",
    ] {
        expected.push((field, &detail[field]));
    }
    gives(row, &expected);
    assert_eq!(row["target"]["path"], detail["target"]["path"], "{row}");
    assert_eq!(
        row.get("excepted").unwrap_or(&json!(false)),
        detail.get("excepted").unwrap_or(&json!(false))
    );
    assert_eq!(
        row.get("omittedEvidence").unwrap_or(&json!(0)),
        detail.get("omittedEvidence").unwrap_or(&json!(0))
    );
    same_evidence(&row["evidence"], &detail["evidence"], &detail["target"]);
    let empty = Vec::new();
    let constraints = row["constraints"].as_array().unwrap_or(&empty);
    let whole = detail["constraints"].as_array().unwrap_or(&empty);
    assert_eq!(constraints.len(), whole.len(), "{row}");
    for (short, whole) in constraints.iter().zip(whole) {
        gives(
            short,
            &[
                ("status", &whole["status"]),
                ("unresolved", &whole["unresolved"]),
            ],
        );
        same_evidence(&short["evidence"], &whole["evidence"], &detail["target"]);
    }
}

fn same_evidence(short: &Value, whole: &Value, target: &Value) {
    let empty = Vec::new();
    let short = short.as_array().unwrap_or(&empty);
    let whole = whole.as_array().unwrap_or(&empty);
    assert_eq!(short.len(), whole.len());
    for (site, detail) in short.iter().zip(whole) {
        gives(
            site,
            &[
                ("line", &detail["lines"]["start"]),
                ("relationKind", &detail["relationKind"]),
                ("spelling", &detail["spelling"]),
                ("targetReason", &detail["targetReason"]),
            ],
        );
        let path = &detail["document"]["path"];
        assert_eq!(site.get("path").unwrap_or(&target["path"]), path, "{site}");
        // The owner's readable key stays when its syntax ID moves to full detail.
        if detail["owner"]["stableLookupKey"].is_string() {
            assert_eq!(site["owner"], detail["owner"]["stableLookupKey"]);
        }
        if detail["target"]["stableLookupKey"].is_string() {
            assert_eq!(site["target"], detail["target"]["stableLookupKey"]);
        }
    }
}

fn same_edge(tag: &str, row: &Value, detail: &Value) {
    let (value, whole) = (&row["value"], &detail["value"]);
    gives(row, &[("view", &detail["view"]), ("role", &detail["role"])]);
    gives(
        value,
        &[
            ("count", &whole["count"]),
            ("reason", &whole["reason"]),
            ("evidenceTier", &whole["evidenceTier"]),
        ],
    );
    for end in ["source", "target"] {
        for field in ["path", "package", "language"] {
            assert_eq!(
                value[end].get(field),
                whole[end].get(field),
                "{tag} {end}.{field}: {row}"
            );
        }
    }
    let empty = Vec::new();
    let sites = value["sites"].as_array().unwrap_or(&empty);
    let wholes = whole["sites"].as_array().unwrap_or(&empty);
    assert_eq!(sites.len(), wholes.len(), "{row}");
    for (site, whole) in sites.iter().zip(wholes) {
        gives(
            site,
            &[
                ("line", &whole["lines"]["start"]),
                ("relationKind", &whole["relationKind"]),
                ("spelling", &whole["spelling"]),
                ("mapping", &whole["mapping"]),
            ],
        );
    }
}

/// The source sets a full row names.
fn sets(value: &Value) -> Vec<Value> {
    match value {
        Value::Object(fields) => fields
            .iter()
            .flat_map(|(field, value)| {
                if field == "sourceSetId" {
                    vec![value.clone()]
                } else {
                    sets(value)
                }
            })
            .collect(),
        Value::Array(items) => items.iter().flat_map(sets).collect(),
        _ => Vec::new(),
    }
}

/// The section facts beside the rows: counts, status and labels.
fn same_meta(short: &Value, whole: &Value) {
    let (meta, detail) = (&short["meta"], &whole["meta"]);
    let (status, summary) = (completeness(short), completeness(whole));
    for field in [
        "status",
        "boundSites",
        "unprovenSites",
        "gapDocuments",
        "limits",
    ] {
        assert_eq!(status.get(field), summary.get(field), "{field}: {meta}");
    }
    let candidates = summary["gapCandidates"].as_array().map_or(0, Vec::len);
    assert_eq!(
        status["gapCandidates"].as_array().map_or(0, Vec::len),
        candidates
    );
    for view in ["out", "in", "users"] {
        let (header, summary) = (&meta["references"][view], &detail["references"][view]);
        assert_eq!(header.is_object(), summary.is_object(), "{view}: {meta}");
        for field in ["status", "boundSites", "unprovenSites", "gapDocuments"] {
            assert_eq!(header.get(field), summary["completeness"].get(field));
        }
        assert_eq!(header.get("counts"), summary.get("counts"));
    }
    let (check, header) = (&meta["rules"]["check"], &detail["rules"]["check"]);
    for field in ["counts", "testCounts"] {
        assert_eq!(check.get(field), header.get(field), "{field}: {meta}");
    }
    for field in ["metric", "eligibleCount", "metricsVersion"] {
        assert_eq!(meta["metrics"].get(field), detail["metrics"].get(field));
    }
    let partial = &detail["metrics"]["partialFileCount"];
    if partial.as_u64().is_some_and(|count| count > 0) {
        assert_eq!(&meta["metrics"]["partialFileCount"], partial);
    }
    assert_eq!(short["aspect"], whole["aspect"]);
    assert_eq!(short["page"]["total"], whole["page"]["total"]);
    assert_eq!(short["page"]["offset"], whole["page"]["offset"]);
}

/// Ask for one aspect in both detail modes and compare them. Adds the row tags it saw.
fn compare(session: &mut Session, mut arguments: Value, seen: &mut BTreeSet<String>) -> Value {
    arguments["schemaVersion"] = json!(1);
    let compact = session.explore(arguments.clone());
    arguments["detail"] = json!("full");
    let full = session.explore(arguments.clone());
    success(&compact);
    success(&full);
    for field in ["partial", "truncated"] {
        if compact["data"]["sections"][0]["page"] == full["data"]["sections"][0]["page"] {
            assert_eq!(
                compact.get(field).unwrap_or(&json!(false)),
                &full[field],
                "{field}: {compact}"
            );
        }
    }
    let (short, whole) = (
        &compact["data"]["sections"][0],
        &full["data"]["sections"][0],
    );
    same_meta(short, whole);
    let restored = expanded_rows(short);
    let detailed = whole["rows"].as_array().unwrap();
    assert!(restored.len() >= detailed.len(), "{arguments}");
    if full["truncated"] == false {
        assert_eq!(restored.len(), detailed.len(), "{arguments}");
    }
    for (row, detail) in restored.iter().zip(detailed) {
        same_row(row, detail, whole, short);
        seen.insert(row["type"].as_str().unwrap().to_owned());
    }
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

/// Restoring the defaults of a compact answer gives back what full detail says, for every row
/// type and every section.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_short_restores_every_section_from_its_defaults() {
    let mut seen = BTreeSet::new();
    let mut sources = files();
    sources.retain(|(path, _)| *path != "web/app.js" && *path != ".trellis/rules.toml");
    sources.extend([
        (
            "web/app.js",
            "import './missing.js';\nimport 'node:fs';\nimport {util} from './util.js';\n\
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
    let mut session = checkout.session(ToolSet::Explore);
    for (kind, target, aspects) in [
        (
            "workspace",
            ".",
            &["declaration", "rules", "endpoints", "metrics"][..],
        ),
        (
            "directory",
            "web",
            &["declaration", "references", "rules", "endpoints", "metrics"],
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
        ("app", "web", &["declaration", "references", "rules"]),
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
            compare(
                &mut session,
                json!({"kind":kind,"target":target,"aspects":[aspect],"limit":50}),
                &mut seen,
            );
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
    let mut session = checkout.session(ToolSet::Explore);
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

/// Every way a section is partial today, and the code that says why.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_short_every_partial_answer_says_why() {
    let macros = "macro_rules! wrap { ($($t:tt)*) => { $($t)* }; }\n";
    let hidden = format!("{macros}fn hides() {{ wrap!(helper()); }}\n");
    let text = "fn says() { let _ = relay!(\"read failed\"); }\n".to_owned();
    let missing = "include!(concat!(env!(\"OUT_DIR\"), \"/none.rs\"));\nfn other() {}\n";
    // The callers of `helper`: what is off, and the codes it gives.
    for (name, extra, bound, expected) in [
        ("proved", None, true, vec![]),
        ("unbound", None, false, vec!["unprovenSites"]),
        (
            "name in a macro",
            Some(&hidden),
            true,
            vec!["unprovenMentions"],
        ),
        ("a macro's text", Some(&text), true, vec!["macroText"]),
        (
            "both",
            Some(&hidden),
            false,
            vec!["unprovenSites", "unprovenMentions"],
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
            &mut checkout.session(ToolSet::Explore),
            json!({"kind":"symbol","target":"a.rs::helper","aspects":["callers"]}),
            &mut BTreeSet::new(),
        );
        assert_eq!(codes(&answer), expected, "{name}: {answer}");
        for warning in answer["warnings"].as_array().into_iter().flatten() {
            assert_eq!(warning["count"], 1, "{name}: {answer}");
        }
    }
    let checkout = published(&Spec::syntax_only(&[
        ("src/lib.rs", missing),
        ("src/a.rs", "pub fn helper() {}\n"),
    ]))
    .await;
    let answer = compare(
        &mut checkout.session(ToolSet::Explore),
        json!({"kind":"symbol","target":"src/a.rs::helper","aspects":["callers"]}),
        &mut BTreeSet::new(),
    );
    assert_eq!(answer["partial"], true, "{answer}");
    assert!(codes(&answer).contains(&"unreadSource"), "{answer}");

    // A callee list whose own body has unmeasured source, and what always is observed only.
    let sources = [
        (
            "Cargo.toml",
            "[package]\nname = \"srv\"\nversion = \"0.1.0\"\n",
        ),
        ("src/lib.rs", hidden.as_str()),
        ("web/bad.js", "const broken = ;\n"),
        (
            ".trellis/rules.toml",
            "version = 1\n[layers.code]\norder = 1\npaths = [\"src/**\"]\n",
        ),
    ];
    let checkout = Checkout::with_files(&sources).await;
    let mut session = checkout.session(ToolSet::Explore);
    let mut missing = Vec::new();
    for (kind, target, aspect, code) in [
        ("symbol", "src/lib.rs::hides", "callees", "unmeasuredSource"),
        ("file", "src/lib.rs", "references", "unmeasuredSource"),
        ("file", "web/bad.js", "metrics", "unmeasuredSource"),
        ("workspace", ".", "metrics", "unmeasuredSource"),
        ("file", "src/lib.rs", "metrics", "observedOnly"),
        ("file", "src/lib.rs", "rules", "observedOnly"),
        ("file", "src/lib.rs", "endpoints", "observedOnly"),
        ("workspace", ".", "declaration", "unmeasuredSource"),
        ("workspace", ".", "rules", "observedOnly"),
    ] {
        let answer = compare(
            &mut session,
            json!({"kind":kind,"target":target,"aspects":[aspect]}),
            &mut BTreeSet::new(),
        );
        assert_eq!(answer["partial"], true, "{target} {aspect}: {answer}");
        if !codes(&answer).contains(&code) {
            missing.push(format!("{target} {aspect} lacks {code}: {answer}"));
        }
    }
    assert!(missing.is_empty(), "{}", missing.join("\n"));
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
    let mut session = checkout.session(ToolSet::Explore);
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

/// With several sections, only the ones with something to report carry labels, and the
/// envelope has them all.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_short_labels_name_the_section_they_are_about() {
    let checkout = Checkout::new().await;
    let mut session = checkout.session(ToolSet::Explore);
    let answer = session.explore(json!({"schemaVersion":1,"kind":"symbol",
        "target":"src/lib.rs::target","aspects":["declaration","callers"]}));
    success(&answer);
    assert_eq!(answer["partial"], true, "{answer}");
    assert!(answer.get("catchingUp").is_none(), "{answer}");
    let declaration = section(&answer, "declaration");
    assert_eq!(
        declaration["meta"]["labels"],
        json!({"warnings":[{"code":"syntaxOnly"}]})
    );
    let labels = &section(&answer, "callers")["meta"]["labels"];
    assert_eq!(labels["partial"], true, "{labels}");
    assert_eq!(codes(labels), codes(&answer));
    // The sections that weren't asked for are one entry.
    assert_eq!(
        answer["data"]["omitted"],
        json!([{"reason":"not_requested","aspects":["callees","references","rules",
            "endpoints","source","metrics"]}])
    );
}

/// The example of #1852: a call in a macro's arguments is marked wherever Trellis lists it, and
/// one outside has no new field.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_short_calls_in_macros_are_marked() {
    let source = "pub struct Cart {\n    units: Vec<u32>,\n}\n\n\
        pub fn price(units: u32) -> u32 {\n    units * 3\n}\n\n\
        impl Cart {\n    pub fn direct(&self) -> u32 {\n        price(1)\n    }\n\n    \
        pub fn in_macro(&self) {\n        assert!(price(1) > 0);\n    }\n\n    \
        pub fn both(&self) {\n        price(2);\n        assert!(price(2) > 0);\n    }\n}\n";
    let mut spec = Spec::new(&[("src/lib.rs", source)]);
    spec.bindings = vec![
        bind("direct", 0, "price"),
        bind("in_macro", 0, "price"),
        bind("both", 0, "price"),
        bind("both", 1, "price"),
    ];
    let checkout = published(&spec).await;
    let mut session = checkout.session(ToolSet::Explore);
    let mut tools = checkout.session(ToolSet::Default);
    let marks = |rows: Vec<Value>| -> Vec<(String, bool)> {
        rows.into_iter()
            .map(|row| {
                let key = row["callerLookupKey"].as_str().unwrap_or_default();
                let marked = row.get("inMacro").is_some();
                assert!(!marked || row["inMacro"] == true, "{row}");
                (key.replace("src/lib.rs::Cart::", ""), marked)
            })
            .collect()
    };
    let expected = [
        ("direct".to_owned(), false),
        ("in_macro".to_owned(), true),
        ("both".to_owned(), false),
        ("both".to_owned(), true),
    ];
    let answer = session.explore(json!({"schemaVersion":1,"kind":"symbol",
        "target":"src/lib.rs::price","aspects":["callers"]}));
    assert_eq!(
        marks(rows(section(&answer, "callers"), "incoming_call")),
        expected
    );
    for compact in [true, false] {
        let listed = tools.ask(
            "trellis_incoming_calls",
            json!({"schemaVersion":1,"lookupKey":"src/lib.rs::price","compact":compact}),
        );
        let listed = listed["data"]["callers"].as_array().unwrap().clone();
        let marked: Vec<_> = marks(listed)
            .into_iter()
            .map(|(_, marked)| marked)
            .collect();
        assert_eq!(marked, [false, true, false, true], "compact:{compact}");
        let listed = tools.ask(
            "trellis_outgoing_calls",
            json!({"schemaVersion":1,"lookupKey":"src/lib.rs::Cart::both","compact":compact}),
        );
        let listed = listed["data"]["calls"].as_array().unwrap().clone();
        let marked: Vec<_> = marks(listed)
            .into_iter()
            .map(|(_, marked)| marked)
            .collect();
        assert_eq!(marked, [false, true], "compact:{compact}");
        // A graph edge is marked only when every one of its sites is in a macro.
        for (caller, marked) in [
            ("direct", vec![false]),
            ("in_macro", vec![true]),
            ("both", vec![false, true]),
        ] {
            let graph = tools.ask(
                "trellis_call_graph",
                json!({"schemaVersion":1,"lookupKey":format!("src/lib.rs::Cart::{caller}"),
                    "depth":1,"compact":compact}),
            );
            let edges = graph["data"]["result"]["edges"].as_array().unwrap();
            let marks: Vec<_> = edges
                .iter()
                .map(|edge| edge.get("inMacro").is_some())
                .collect();
            assert_eq!(marks, marked, "{caller}: {graph}");
        }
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
    loop {
        arguments["offset"] = json!(all.len());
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
        if next.is_null() {
            assert_eq!(page["page"]["total"], all.len());
            return all;
        }
        assert!(!rows.is_empty(), "{answer}");
        assert_eq!(*next, all.len());
    }
}

/// With `--text-results` no compact page passes 10,240 bytes, and following `nextOffset`
/// gives the default mode's rows, each once and in order.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_short_text_pages_fit_and_reach_every_row() {
    let checkout = crate::explore_row_bytes::checkout().await;
    let mut wide = checkout.session(ToolSet::Explore);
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
            assert!(next.is_null() || *next == count, "{page}");
            if next.is_null() {
                assert_eq!(page["page"]["total"], count, "{page}");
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

/// As [`follow`], without the page bound.
fn follow_any(session: &mut Session, mut arguments: Value) -> Vec<Value> {
    arguments["schemaVersion"] = json!(1);
    let mut all = Vec::new();
    loop {
        arguments["offset"] = json!(all.len());
        let answer = session.explore(arguments.clone());
        success(&answer);
        arguments["expectedBasis"] = answer["basis"].clone();
        let page = &answer["data"]["sections"][0];
        all.extend(expanded_rows(page));
        if page["page"]["nextOffset"].is_null() {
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
