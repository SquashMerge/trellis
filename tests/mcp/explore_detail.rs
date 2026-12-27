#![cfg(feature = "test-support")]
use crate::explore_catalog::{Checkout, completeness, expanded_rows, rows, section, success};
use crate::graph_fixtures::{Publisher, Spec, bind};
use serde_json::{Value, json};
use std::sync::{Arc, atomic::AtomicBool};
use trellis::{
    index_coordinator::IndexJobCoordinator,
    indexer::IndexOptions,
    semantic_evidence::Resolution,
    store::topology::{TopologyRoots, WorkspaceIdentity},
};

#[test]
fn explore_full_schema_retains_typed_failures_and_lookup_selectors() {
    use trellis::mcp::catalog::{OutputSchemas, advertised};
    let tools = advertised(OutputSchemas::Full);
    let schema = &tools[0]["outputSchema"];
    let envelope = |code: &str, details: Value| {
        let mut error = json!({"code":code,"message":"failed","retryable":false,
            "currentBasis":null,"currentContentHash":null});
        error
            .as_object_mut()
            .unwrap()
            .extend(details.as_object().unwrap().clone());
        json!({"schemaVersion":1,"requestId":"failure","error":error})
    };
    let cases = [
        (
            envelope(
                "workspace_selection_failed",
                json!({"attemptedWorkspace":{"kind":"invalid_type","jsonType":"array"}}),
            ),
            vec![
                ("/attemptedWorkspace/kind", json!("invented")),
                ("/attemptedWorkspace/jsonType", json!("path")),
                ("/attemptedWorkspace", json!({"kind":"path","extra":true})),
            ],
        ),
        (
            envelope(
                "invalid_rules",
                json!({"diagnostic":{"code":"invalid_rules","kind":"toml","path":".trellis/rules.toml",
                    "range":{"start":0,"end":1},"line":1,"column":1,"attribution":"token","message":"bad rule"}}),
            ),
            vec![("/diagnostic", json!({})), ("/diagnostic/line", json!(-1))],
        ),
        (
            envelope(
                "building",
                json!({"retryable":true,"currentBasis":{"indexGeneration":"123e4567-e89b-42d3-a456-426614174000","indexRevision":7},
                    "retryAfterMs":250,"progress":{"phase":"reading","completed":1,"total":2}}),
            ),
            vec![("/progress", json!({})), ("/progress/total", json!("two"))],
        ),
        (
            envelope(
                "unsupported_target",
                json!({"candidates":[{"kind":"symbol","target":"lookup"}],
                    "alternative":{"kind":"directory","target":"src"}}),
            ),
            vec![
                ("/candidates/0/kind", json!("directory")),
                ("/candidates/0/target", json!(false)),
                (
                    "/candidates/0",
                    json!({"kind":"file","target":"src/lib.rs","extra":true}),
                ),
                ("/alternative/kind", json!("file")),
                ("/alternative/target", json!("")),
                (
                    "/alternative",
                    json!({"kind":"directory","target":"src","extra":true}),
                ),
            ],
        ),
    ];
    let checks: Vec<_> = cases
        .into_iter()
        .map(|(answer, mutations)| {
            let invalid: serde_json::Map<_, _> = mutations
                .into_iter()
                .map(|(path, value)| {
                    let mut bad = answer.clone();
                    *bad["error"].pointer_mut(path).unwrap() = value;
                    (path.to_owned(), bad)
                })
                .collect();
            json!({"name":"trellis_explore","structuredContent":answer,
                "fullSchema":schema,"invalidVariants":invalid})
        })
        .collect();
    crate::mcp_protocol::validate_structured_content(&checks);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_reference_only_sections_keep_page_local_proof_in_full_detail() {
    use crate::graph_query_store::ReferenceCheckout;
    use trellis::mcp::catalog::{OutputSchemas, advertised};
    let ReferenceCheckout {
        temp,
        identity,
        topology,
        ..
    } = ReferenceCheckout::publish(false);
    let checkout = Checkout::published(temp, identity, topology).await;
    let mut session = checkout.session();
    let full = &advertised(OutputSchemas::Full)[0]["outputSchema"];
    let mut pairs = Vec::new();
    for detail in ["compact", "full"] {
        for (target, aspect) in [
            ("src/lib.rs::caller", "callees"),
            ("src/endpoint.rs::target", "callers"),
        ] {
            let answer = session.explore(json!({"schemaVersion":1,"target":target,
                "kind":"symbol","aspects":[aspect],"detail":detail}));
            success(&answer);
            if detail == "compact" {
                // #1852: the row, the gap it sits in and one status; its proof is full-only.
                let page = section(&answer, aspect);
                let references = rows(page, "references");
                assert_eq!(references.len(), 1, "{page}");
                assert_eq!(references[0]["document"]["path"], "src/lib.rs");
                assert!(references[0].get("provenanceId").is_none(), "{page}");
                assert_eq!(page["meta"]["referenceCoverage"]["gapDocuments"], 1);
                assert!(page["meta"].get("referenceProvenance").is_none(), "{page}");
                assert_eq!(completeness(page)["status"], "gaps");
                let mut bare = answer.clone();
                let meta = bare["data"]["sections"][0]["meta"].as_object_mut().unwrap();
                meta.remove("completeness");
                pairs.push(json!({"name":"trellis_explore","structuredContent":answer,
                    "fullSchema":full,"invalidVariants":{"no completeness":bare}}));
                continue;
            }
            let mut invalid = serde_json::Map::new();
            for field in ["referenceCoverage", "referenceProvenance"] {
                let mut bad = answer.clone();
                bad["data"]["sections"][0]["meta"]
                    .as_object_mut()
                    .unwrap()
                    .remove(field);
                invalid.insert(format!("missing {field}"), bad);
            }
            for (path, bad_value) in [
                ("/meta/referenceCoverage/gapDocuments", json!(-1)),
                ("/meta/referenceProvenance/0/derivedFrom", json!({})),
                (
                    "/meta/referenceProvenance/0/derivedFrom/recordKind",
                    json!("symbolInformation"),
                ),
                ("/meta/referenceProvenance/0/basis", json!({})),
                ("/meta/referenceProvenance/0/document", json!({})),
                (
                    "/meta/referenceProvenance/0/basis/producerHash",
                    json!("not a hash"),
                ),
                (
                    "/meta/referenceProvenance/0/basis/language",
                    json!("invented"),
                ),
                (
                    "/meta/referenceProvenance/0/document/language",
                    json!("invented"),
                ),
                (
                    "/meta/referenceProvenance/0/document/path",
                    json!("../escape.rs"),
                ),
                ("/rows/0/row/range", json!({"start":1})),
                ("/rows/0/row/projection", json!({})),
                (
                    "/rows/0/row/projection",
                    json!({
                        "currentPin":true,"semanticBasisPin":false,
                        "basisNativeRevisionId":false,"semanticStatus":true
                    }),
                ),
                ("/rows/0/row/roles", json!(["call"])),
            ] {
                let mut bad = answer.clone();
                *bad["data"]["sections"][0]
                    .pointer_mut(path)
                    .unwrap_or_else(|| panic!("missing mutation target {path}")) = bad_value;
                invalid.insert(path.into(), bad);
            }
            let mut bad = answer.clone();
            bad["data"]["sections"][0]["rows"][0]["row"]["origin"] = json!("expansion");
            invalid.insert("invented origin".into(), bad);
            pairs.push(json!({"name":"trellis_explore","structuredContent":answer,
                "fullSchema":full,"invalidVariants":invalid}));
            let page = section(&answer, aspect);
            let references = rows(page, "references");
            assert_eq!(references.len(), 1, "{page}");
            assert_eq!(
                crate::list_status::section_cursor(page),
                json!({"offset":0,"total":1,"nextOffset":null})
            );
            // The reference sits in a Rust gap, which earns no reference credit (#1793).
            assert_eq!(page["meta"]["referenceCoverage"]["gapDocuments"], 1);
            let proofs = page["meta"]["referenceProvenance"].as_array().unwrap();
            assert_eq!(proofs.len(), 1);
            assert_eq!(references[0]["provenanceId"], proofs[0]["id"]);
            assert_eq!(proofs[0]["producerId"], "rust-analyzer");

            let terminal = session.explore(json!({"schemaVersion":1,"target":target,
                "kind":"symbol","aspects":[aspect],"detail":detail,"offset":1}));
            let page = section(&terminal, aspect);
            assert_eq!(page["rows"], json!([]));
            assert_eq!(page["meta"]["referenceProvenance"], json!([]));
            let mut no_metadata = terminal.clone();
            let meta = no_metadata["data"]["sections"][0]["meta"]
                .as_object_mut()
                .unwrap();
            for key in ["native", "referenceCoverage", "referenceProvenance"] {
                meta.remove(key);
            }
            pairs.push(json!({"name":"trellis_explore","structuredContent":terminal,
                "fullSchema":full,"invalidVariants":{"terminal page without native or reference metadata":no_metadata}}));
        }
        for (target, view) in [("src/lib.rs", "out"), ("src/endpoint.rs", "in")] {
            let answer = session.explore(json!({"schemaVersion":1,"target":target,
                "kind":"file","aspects":["references"],"detail":detail}));
            success(&answer);
            let page = section(&answer, "references");
            let edge = rows(page, "reference_production")
                .into_iter()
                .find(|row| row["view"] == view)
                .expect("producer reference edge");
            let site = &edge["value"]["sites"][0];
            assert_eq!(site["relationKind"], "reference");
            if detail == "compact" {
                assert!(site.get("provenanceId").is_none(), "{site}");
                pairs.push(json!({"name":"trellis_explore","structuredContent":answer,
                    "fullSchema":full}));
                continue;
            }
            assert_eq!(
                site["provenanceId"],
                page["meta"]["referenceProvenance"][0]["id"]
            );
            let mut invalid = answer.clone();
            invalid["data"]["sections"][0]["meta"]["referenceProvenance"][0]["derivedFrom"]["recordKind"] =
                json!("relationship");
            pairs.push(json!({"name":"trellis_explore","structuredContent":answer,
                "fullSchema":full,"invalidVariants":{"non-occurrence architecture proof":invalid}}));
        }
    }
    crate::mcp_protocol::validate_structured_content(&pairs);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn architecture_explore_distinguishes_recovered_and_native_joined_sites() {
    use crate::graph_query_store::ReferenceCheckout;
    use std::collections::BTreeSet;

    let ReferenceCheckout {
        temp,
        identity,
        topology,
        ..
    } = ReferenceCheckout::coverage_case(true, false);
    let checkout = Checkout::published(temp, identity, topology).await;
    let mut session = checkout.session();
    let mut checks = Vec::new();
    for detail in ["compact", "full"] {
        for (kind, target, aspect, view) in [
            ("file", "src/lib.rs", "references", "out"),
            ("file", "src/endpoint.rs", "references", "in"),
            ("layer", "api", "rules", ""),
        ] {
            let answer = session.explore(json!({"schemaVersion":1,"kind":kind,
                "target":target,"aspects":[aspect],"detail":detail,"limit":20}));
            success(&answer);
            assert!(!answer.to_string().contains("_recoveredDisplaySite"));
            let page = section(&answer, aspect);
            let edges: Vec<Value> = expanded_rows(page)
                .into_iter()
                .filter(|row| match row["type"].as_str().unwrap() {
                    "observed_user" => aspect == "rules",
                    "reference_production" | "reference_test" => row["row"]["view"] == view,
                    _ => false,
                })
                .map(|mut row| row["row"].take())
                .collect();
            let mut recovered = BTreeSet::new();
            let mut native = false;
            let mut roles = BTreeSet::new();
            for edge in &edges {
                for site in edge["value"]["sites"].as_array().unwrap() {
                    let line = if detail == "compact" {
                        &site["line"]
                    } else {
                        &site["lines"]["start"]
                    };
                    if site["origin"] == "ownerPickup" {
                        assert_eq!(site["relationKind"], "reference");
                        // A compact site is told apart by its place (#1852).
                        assert_eq!(site.get("range").is_some(), detail == "full");
                        recovered.insert(if detail == "full" {
                            site["provenanceId"].to_string()
                        } else {
                            format!("{} {}", edge["value"]["source"], site["line"])
                        });
                        if aspect == "rules" {
                            roles.insert(edge["role"].as_str().unwrap());
                        }
                    } else if *line == 8
                        && site["spelling"]
                            .as_str()
                            .is_some_and(|spelling| spelling.ends_with("target"))
                        && site["mapping"] == "semantic"
                    {
                        native = true;
                        if detail == "compact" {
                            assert!(site.get("range").is_none());
                            assert!(site.get("provenanceId").is_none());
                        } else {
                            assert_eq!(site["evidenceKind"], "semanticReference");
                            assert!(site["callId"].is_null());
                            assert!(
                                !page["meta"]["referenceProvenance"]
                                    .as_array()
                                    .unwrap()
                                    .iter()
                                    .any(|proof| proof["id"] == site["provenanceId"])
                            );
                        }
                    }
                }
            }
            assert!(native, "{page}");
            assert_eq!(recovered.len(), if view == "out" { 1 } else { 2 }, "{page}");
            if detail == "compact" {
                assert!(page["meta"].get("referenceProvenance").is_none());
                if aspect == "rules" {
                    assert_eq!(roles, BTreeSet::from(["production", "test"]));
                    checks.push(page["meta"]["rules"]["check"]["counts"].clone());
                }
                continue;
            }
            // The outbound view can share a page with inbound self-edges. Every
            // proof must close over some emitted site, and the selected view's
            // recovered sites must all appear in that table.
            let proof_ids: BTreeSet<_> = page["meta"]["referenceProvenance"]
                .as_array()
                .unwrap()
                .iter()
                .map(|proof| proof["id"].to_string())
                .collect();
            assert_eq!(recovered, proof_ids);
            if aspect == "rules" {
                assert_eq!(roles, BTreeSet::from(["production", "test"]));
                checks.push(page["meta"]["rules"]["check"]["counts"].clone());
            }
        }
    }
    assert_eq!(checks[0], checks[1]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn endpoint_explore_filters_references_to_the_handler_and_keeps_http_callers() {
    use crate::{graph_query_store::publish_reference_docs, semantic_batch_support::DocSpec};
    use trellis::mcp::catalog::{OutputSchemas, advertised};

    const SOURCE: &str = r#"use axum::http::Method;
enum Core { Inner, Outer }
async fn core(m: Method, s: String) {
    let route = Core::parse(&m, &s);
    match route { _ => {} }
}
fn answer(route: Core) {
    match route {
        Core::Inner => { passthrough!(target()); }
        Core::Outer => { passthrough!(target()); }
    }
}
impl Core {
    fn parse(method: &Method, suffix: &str) -> Option<Self> {
        match (method, suffix) {
            (&Method::GET, "inner") => Some(Self::Inner),
            (&Method::GET, "outer") => Some(Self::Outer),
            _ => None,
        }
    }
}
fn router() -> Router {
    Router::new().route("/api/checkouts/:root_key/*suffix", get(core).post(core))
}
pub fn target() {}
"#;
    const SYMBOL: &str = "rust-analyzer cargo reference-gap 0.1.0 target().";
    let files = [
        ("src/lib.rs", SOURCE),
        (
            "Cargo.toml",
            "[package]\nname = \"reference-gap\"\nversion = \"0.1.0\"\n",
        ),
        (
            "web/app.js",
            "export async function load() { await fetch('/api/checkouts/project/inner'); }\n",
        ),
        ("web/package.json", "{\"name\":\"web\"}\n"),
        (
            ".trellis/rules.toml",
            "version = 1\n[apps.server]\nroots = [\"src\"]\n[apps.web]\nroots = [\"web\"]\n",
        ),
    ];
    let mut baseline = None;
    let schema = &advertised(OutputSchemas::Full)[0]["outputSchema"];
    let mut pairs = Vec::new();
    for recovered in [false, true] {
        let mut doc = DocSpec::new("src/lib.rs").symbol(SYMBOL, 26, &[]);
        for (line, text) in SOURCE.lines().enumerate() {
            if (recovered || text.starts_with("pub fn target"))
                && let Some(column) = text.find("target")
            {
                let line = line as i32;
                let column = column as i32;
                doc = doc.occurrence(
                    &[line, column, column + 6],
                    &[],
                    SYMBOL,
                    i32::from(text.starts_with("pub fn target")),
                );
            }
        }
        let (temp, identity, topology, _) = publish_reference_docs(&files, vec![doc]);
        let checkout = Checkout::published(temp, identity, topology).await;
        let mut session = checkout.session();
        for detail in ["full", "compact"] {
            let endpoint = session.explore(json!({"schemaVersion":1,"kind":"endpoint",
                "target":"GET /api/checkouts/{root_key}/inner","aspects":["callers","callees"],"detail":detail}));
            success(&endpoint);
            let caller_index = endpoint["data"]["sections"]
                .as_array()
                .unwrap()
                .iter()
                .position(|page| page["aspect"] == "callers")
                .unwrap();
            let mut invalid = serde_json::Map::new();
            for (key, value) in [
                ("referenceCoverage", json!({"gapDocuments":0})),
                ("referenceProvenance", json!([])),
            ] {
                let mut bad = endpoint.clone();
                bad["data"]["sections"][caller_index]["meta"][key] = value;
                invalid.insert(format!("HTTP callers with {key}"), bad);
            }
            let mut bad = endpoint.clone();
            bad["data"]["sections"][caller_index]["rows"]
                .as_array_mut()
                .unwrap()
                .push(json!({"type":"references","row":{}}));
            invalid.insert("HTTP callers with a reference row".into(), bad);
            // The handler's callees are a declaration's callees: coverage and proofs stay
            // required, whatever the page's rows and native metadata.
            let callee_index = endpoint["data"]["sections"]
                .as_array()
                .unwrap()
                .iter()
                .position(|page| page["aspect"] == "callees")
                .unwrap();
            let required: &[&str] = if detail == "full" {
                &["referenceCoverage", "referenceProvenance"]
            } else {
                &["completeness"]
            };
            for key in required {
                let mut bad = endpoint.clone();
                let meta = bad["data"]["sections"][callee_index]["meta"]
                    .as_object_mut()
                    .unwrap();
                meta.remove("native");
                meta.remove(*key);
                invalid.insert(format!("handler callees without {key}"), bad);
            }
            pairs.push(
                json!({"name":"trellis_explore","structuredContent":endpoint,
                "fullSchema":schema,"invalidVariants":invalid}),
            );
            let callers = section(&endpoint, "callers");
            assert!(callers["meta"].get("referenceCoverage").is_none());
            assert!(callers["meta"].get("referenceProvenance").is_none());
            let sites = rows(callers, "endpoint_site");
            assert_eq!(sites.len(), 1);
            // #1740: structural endpoint callers carry no native completeness, so their page
            // repeats none; the handler's callees, a native relation, do.
            assert!(completeness(callers).is_null(), "{callers}");
            assert_eq!(
                callers["page"],
                json!({"offset":0,"nextOffset":null,"total":1}),
                "{detail}"
            );
            crate::list_status::section_cursor(section(&endpoint, "callees"));
            let http = sites[0]["site"]["caller"]["stableLookupKey"].clone();
            assert_eq!(http, "web/app.js::load");
            if let Some(prior) = &baseline {
                assert_eq!(&http, prior);
            } else {
                baseline = Some(http);
            }
            let callees = section(&endpoint, "callees");
            let selected = rows(callees, "references");
            assert_eq!(selected.len(), usize::from(recovered), "{callees}");
            if recovered {
                let owner = session.explore(json!({"schemaVersion":1,"kind":"symbol",
                    "target":"src/lib.rs::answer","aspects":["callees"],"detail":detail}));
                let both = rows(section(&owner, "callees"), "references");
                assert_eq!(both.len(), 2, "{owner}");
                assert_eq!(selected[0], both[0], "the other arm shares the same owner");
                assert_eq!(
                    selected[0].get("provenanceId"),
                    callees["meta"]["referenceProvenance"][0].get("id")
                );
            }
        }
    }
    crate::mcp_protocol::validate_structured_content(&pairs);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_detail_default_keeps_navigation_and_unresolved_status() {
    let checkout = Checkout::new().await;
    let mut session = checkout.session();
    let mut args = json!({"schemaVersion":1,"target":"src/lib.rs::target"});
    let default = session.explore(args.clone());
    let callers = crate::explore_catalog::completeness(section(&default, "callers"));
    assert_eq!(callers["status"], "listed", "{default}");
    assert_eq!(callers["reasons"], json!(["unprovenSites"]), "{default}");
    assert_eq!(default["truncated"], false, "{default}");
    let declaration = &rows(section(&default, "declaration"), "declaration")[0];
    assert_eq!(declaration["path"], "src/lib.rs");
    assert_eq!(
        declaration["value"]["stableLookupKey"],
        "src/lib.rs::target"
    );
    assert_eq!(declaration["value"]["declaration"]["name"], "target");
    assert_eq!(declaration["value"]["declaration"]["kind"], "function");
    assert_eq!(declaration["value"]["lines"], json!({"start":2,"end":2}));
    let declarations = section(&default, "declaration");
    assert_eq!(
        value(declarations, &declaration["value"], "freshness"),
        "fresh"
    );
    assert_eq!(
        value(declarations, &declaration["value"], "evidenceTier"),
        "syntax"
    );
    assert!(declaration["value"]["declaration"].get("header").is_none());

    let callers = section(&default, "callers");
    let incoming = rows(callers, "incoming_call");
    assert_eq!(incoming.len(), 5);
    assert_eq!(callers["meta"]["defaults"]["bindingMatch"], "noTarget");
    for row in &incoming {
        assert_eq!(value(callers, row, "freshness"), "fresh");
        assert_eq!(value(callers, row, "bindingMatch"), "noTarget");
        assert_eq!(value(callers, row, "disposition"), "unresolved");
        assert_eq!(value(callers, row, "boundaryReason"), "missingEvidence");
        // #1672: the caller's key is its handle; IDs and ranges are full-only.
        assert!(row["callerLookupKey"].is_string());
        assert!(row.get("callId").is_none() && row.get("ownerSyntaxId").is_none());
        // The key starts with the path (#1852).
        assert!(row.get("path").is_none() && row["line"].is_number());
        assert!(row.get("doc").is_none() && row.get("document").is_none());
    }
    assert_eq!(completeness(callers)["unprovenSites"], 5);
    assert_eq!(default["warnings"], json!([{"code":"syntaxOnly"}]));
    assert_no_proofs(&default);

    args["detail"] = json!("compact");
    let mut explicit = session.explore(args);
    explicit["requestId"] = default["requestId"].clone();
    assert_eq!(explicit, default);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_detail_keeps_current_target_selectors() {
    let checkout = calls_checkout(CallEvidence::Fresh).await;
    let mut session = checkout.session();
    let answer = session.explore(json!({"schemaVersion":1,"kind":"symbol",
        "target":"a.rs::run","aspects":["callees"]}));
    let callees = section(&answer, "callees");
    let calls = rows(callees, "outgoing_call");
    assert_eq!(calls.len(), 2);
    assert_eq!(value(callees, &calls[0], "freshness"), "fresh");
    assert_eq!(value(callees, &calls[0], "disposition"), "resolved");
    assert_eq!(calls[0]["target"]["kind"], "internal");
    assert!(calls[0]["target"]["syntaxId"].is_string());
    assert!(calls[0].get("targetId").is_none());
    assert_eq!(calls[0]["target"]["path"], "a.rs");
    assert_eq!(calls[1]["disposition"], "external");
    assert_eq!(calls[1]["target"]["kind"], "external");
    assert!(calls[1]["target"]["symbol"]["symbol"].is_string());
    assert_no_proofs(&answer);
}

enum CallEvidence {
    Fresh,
    StaleProducer,
    Historical,
}

async fn calls_checkout(evidence: CallEvidence) -> Checkout {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("checkout");
    std::fs::create_dir_all(root.join(".git")).unwrap();
    let identity = WorkspaceIdentity::discover(Some(&root), &root)
        .unwrap()
        .attach_marker()
        .unwrap();
    let rules = r#"version = 1
[layers.code]
order = 1
paths = ["a.rs"]
[roles.entry]
select = { name = "run" }
[roles.helper]
select = { name = "helper" }
[[rules]]
id = "entry-calls-helper"
for_each = "entry"
require = [{ calls = "helper" }]
"#;
    let mut spec = Spec::new(&[
        ("a.rs", "fn run() { helper(); outside(); } fn helper() {}\n"),
        (".trellis/rules.toml", rules),
    ]);
    let mut external = bind("run", 1, "outside");
    external.resolution = Resolution::External;
    external.target = None;
    spec.bindings = vec![bind("run", 0, "helper"), external];
    if matches!(evidence, CallEvidence::StaleProducer) {
        spec.requested_version = "v2".into();
    }
    if matches!(evidence, CallEvidence::Historical) {
        spec.files.push(("z.rs".into(), "fn z() {}\n".into()));
    }
    let mut publisher = Publisher::open(temp.path(), &root);
    publisher
        .store
        .mcp_prepare_virgin_queue_for_tests()
        .unwrap();
    let basis = publisher.publish(&spec);
    if matches!(evidence, CallEvidence::Historical) {
        // A producer-version mismatch makes bindings stale but does not create a
        // projection. Advance native indexing with an unrelated edit, leaving a.rs
        // unchanged on the earlier semantic basis.
        std::fs::write(root.join("z.rs"), "fn z() { z(); }\n").unwrap();
        let writer = publisher.store.writer_session_for_tests().unwrap();
        let head = IndexJobCoordinator::prepare_with_session(&publisher.store, Some(basis), writer)
            .unwrap()
            .run_serving(
                &IndexOptions::new(root.clone()),
                &Arc::new(AtomicBool::new(false)),
                |_| {},
            )
            .unwrap();
        assert_ne!(head, basis);
    }
    drop(publisher);
    let topology =
        TopologyRoots::isolated_for_tests(temp.path().join("cache"), temp.path().join("data"));
    Checkout::published(temp, identity, topology).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_detail_keeps_effective_stale_status_without_a_target_claim() {
    let checkout = calls_checkout(CallEvidence::StaleProducer).await;
    let mut session = checkout.session();

    for (target, aspect, tag, count) in [
        ("a.rs::run", "callees", "outgoing_call", 2),
        ("a.rs::helper", "callers", "incoming_call", 1),
    ] {
        let mut args =
            json!({"schemaVersion":1,"kind":"symbol","target":target,"aspects":[aspect]});
        let default = session.explore(args.clone());
        args["detail"] = json!("full");
        let full = session.explore(args);
        assert_eq!(full["partial"], true, "{full}");
        for answer in [&default, &full] {
            success(answer);
            assert_eq!(completeness(section(answer, aspect))["status"], "listed");
            assert_eq!(answer["truncated"], false, "{answer}");
            assert!(crate::explore_catalog::codes(answer).contains(&"staleEvidence"));
            let calls_section = section(answer, aspect);
            let calls = rows(calls_section, tag);
            assert_eq!(calls.len(), count);
            for call in calls {
                assert_eq!(
                    value(calls_section, &call, "freshness"),
                    "possiblyStale",
                    "{call}"
                );
                assert_eq!(value(calls_section, &call, "disposition"), "staleTarget");
                assert_eq!(value(calls_section, &call, "boundaryReason"), "stale");
                assert!(call["targetId"].is_null());
            }
        }
        let detailed = rows(section(&full, aspect), tag);
        assert_eq!(detailed[0]["binding"]["declaredTarget"]["kind"], "internal");
        if count == 2 {
            assert_eq!(detailed[1]["binding"]["declaredTarget"]["kind"], "external");
        }
        assert!(
            !section(&full, aspect)["meta"]["native"]["provenance"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        let targets: Vec<_> = rows(section(&default, aspect), tag)
            .into_iter()
            .filter_map(|call| call.get("target").cloned())
            .collect();
        assert!(
            targets.is_empty(),
            "stale targets were exposed: {targets:?}"
        );
        assert_no_proofs(&default);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_detail_compacts_projected_rule_constraints() {
    let checkout = calls_checkout(CallEvidence::Historical).await;
    let mut session = checkout.session();
    let mut args = json!({"schemaVersion":1,"kind":"file","target":"a.rs","aspects":["rules"]});
    let compact = session.explore(args.clone());
    args["detail"] = json!("full");
    let full = session.explore(args);
    for answer in [&compact, &full] {
        success(answer);
        assert_eq!(answer["truncated"], false, "{answer}");
    }
    let compact_rules = section(&compact, "rules");
    assert_no_proofs(&compact_rules["rows"]);
    let compact_rows: Vec<Value> = expanded_rows(compact_rules)
        .into_iter()
        .filter(|row| row["type"] == "rule_instance")
        .map(|mut row| row["row"].take())
        .collect();
    let full_rows = rows(section(&full, "rules"), "rule_instance");
    let rule = |row: &&Value| row["rule"] == "entry-calls-helper";
    let compact_row = compact_rows.iter().find(rule).unwrap();
    let full_row = full_rows.iter().find(rule).unwrap();
    let compact_constraint = &compact_row["constraints"][0];
    let full_constraint = &full_row["constraints"][0];
    let projection = &full_constraint["projection"];
    assert_eq!(
        projection["semanticStatus"], "olderBasis",
        "{full_constraint}"
    );
    assert!(
        projection["basisNativeRevisionId"].is_string(),
        "{projection}"
    );
    assert!(projection["currentPin"].is_object(), "{projection}");
    assert!(projection["semanticBasisPin"].is_object(), "{projection}");
    assert_ne!(projection["currentPin"], projection["semanticBasisPin"]);
    assert_eq!(compact_row["freshness"], "possiblyStale");
    assert_eq!(compact_row["status"], full_row["status"]);
    assert_eq!(compact_constraint["status"], full_constraint["status"]);
    assert_eq!(
        compact_constraint.get("unresolved").unwrap_or(&json!([])),
        &full_constraint["unresolved"]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_detail_compacts_architecture_and_source_rows() {
    let mut files = crate::explore_catalog::files();
    files.retain(|(path, _)| *path != "web/app.js");
    files.push((
        "web/app.js",
        "import './missing.js';\nimport 'node:fs';\nimport {util} from './util.js';\n\
         export async function load() { await fetch('/health'); await fetch('/missing'); util(); }\n",
    ));
    let checkout = Checkout::with_files(&files).await;
    let mut session = checkout.session();
    let file = session.explore(
        json!({"schemaVersion":1,"kind":"file","target":"web/app.js",
        "aspects":["declaration","references","rules","endpoints","source"]}),
    );
    success(&file);
    assert_no_proofs(&file);

    let membership = &rows(section(&file, "declaration"), "membership")[0];
    let declarations = section(&file, "declaration");
    assert_eq!(membership["path"], "web/app.js");
    assert_eq!(value(declarations, membership, "app"), "web");
    assert_eq!(value(declarations, membership, "layer"), "web");
    let references = section(&file, "references");
    let modules = rows(references, "reference_module");
    assert!(
        modules
            .iter()
            .any(|row| row["value"]["identity"]["path"] == "web/util.js")
    );
    let packages = rows(references, "reference_external_package");
    assert_eq!(packages[0]["value"]["identity"]["package"], "fs");
    assert_eq!(packages[0]["value"]["evidence"][0]["entry"], "fs");
    let edges = rows(references, "reference_production");
    let edge = edges
        .iter()
        .find(|row| row["value"]["target"]["path"] == "web/util.js")
        .unwrap();
    assert_eq!(value(references, &edge["value"], "freshness"), "fresh");
    // A site states its freshness only when it differs from its edge's.
    assert!(edge["value"]["sites"][0].get("freshness").is_none());
    assert!(edge["value"]["sites"][0]["line"].is_number());
    let unresolved = &rows(references, "reference_unresolved")[0]["value"];
    assert_eq!(unresolved["site"]["spelling"], "'./missing.js'");
    assert_eq!(unresolved["disposition"], "unresolved");
    assert!(unresolved["reason"].is_string());
    assert!(references["meta"]["references"]["out"]["counts"]["mappedSites"].is_number());

    let rules = section(&file, "rules");
    assert_eq!(rules["meta"]["rules"]["rulesFile"], ".trellis/rules.toml");
    let governance = &rows(rules, "governance")[0];
    assert_eq!(governance["paths"][0]["path"], "web/app.js");
    assert!(governance.get("layerPolicy").is_none());
    assert!(rules["meta"]["rules"]["governance"]["layerPolicy"].is_object());
    assert!(rules["meta"]["rules"]["check"]["testCounts"].is_object());
    let instances: Vec<_> = expanded_rows(rules)
        .into_iter()
        .filter(|row| row["type"] == "rule_instance")
        .collect();
    assert!(!instances.is_empty());
    for instance in instances {
        assert!(instance["row"]["status"].is_string());
        assert_eq!(instance["row"]["freshness"], "fresh");
        assert!(instance["row"]["target"].is_object());
    }

    let endpoints = rows(section(&file, "endpoints"), "endpoint");
    let missing = endpoints
        .iter()
        .find(|row| row["pathTemplate"] == "/missing")
        .unwrap();
    assert_eq!(missing["callSites"][0]["confidence"], "unresolved");
    assert!(missing["callSites"][0].get("freshness").is_none());
    let source = section(&file, "source");
    let first = &rows(source, "source_line")[0];
    assert_eq!(first["line"], 1);
    assert_eq!(first["text"], "import './missing.js';\n");
    assert_eq!(first.as_object().unwrap().len(), 2, "{first}");
    assert_eq!(source["meta"]["defaults"]["evidenceTier"], "syntax");
    assert_eq!(
        source["meta"]["source"],
        json!({"path":"web/app.js","totalLines":4})
    );

    let endpoint = session.explore(
        json!({"schemaVersion":1,"kind":"endpoint","target":"GET /health",
        "aspects":["declaration","callers"]}),
    );
    success(&endpoint);
    assert_no_proofs(&endpoint);
    let handlers = rows(section(&endpoint, "declaration"), "handler");
    assert_eq!(handlers[0]["stableLookupKey"], "src/main.rs::health");
    assert!(handlers[0].get("syntaxId").is_none());
    let sites = rows(section(&endpoint, "callers"), "endpoint_site");
    assert_eq!(
        sites[0]["site"]["caller"]["stableLookupKey"],
        "web/app.js::load"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_detail_failed_governance_is_not_a_partial_read() {
    let checkout = Checkout::with_files(&[
        ("a.rs", "fn a() {}\n"),
        (".trellis/rules.toml", "version = ["),
    ])
    .await;
    let mut session = checkout.session();
    let mut args = json!({"schemaVersion":1,"kind":"symbol","target":"a.rs::a",
        "aspects":["declaration","rules"]});
    for detail in [None, Some("full")] {
        if let Some(detail) = detail {
            args["detail"] = json!(detail);
        }
        let reply = session.request(
            "tools/call",
            json!({"name":"trellis_explore","arguments":args}),
        );
        let failure = &reply["result"]["structuredContent"];
        assert_eq!(reply["result"]["isError"], true, "{reply}");
        assert_eq!(failure["error"]["code"], "invalid_rules", "{failure}");
        assert!(failure.get("data").is_none());
        assert!(failure.get("partial").is_none());
    }
}

/// #1672: compact defaults never touch a ready-made `nextCall`. A layer's compact checker
/// rows carry explain hints for instances with omitted evidence; each hint, sent back
/// verbatim, succeeds.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_detail_compact_next_calls_work_as_given() {
    let checkout = Checkout::with_files(&[
        (
            "app_main.js",
            "import('external');\nimport('external');\nimport('external');\n",
        ),
        (
            "lib_000.js",
            "import './app_main.js';\nimport { y } from './app_main.js';\n",
        ),
        ("lib_001.js", "import './app_main.js';\n"),
        (
            ".trellis/rules.toml",
            "version = 1\n[layers.app]\norder = 1\npaths = [\"app_main.js\"]\n\
             [layers.lib]\norder = 2\npaths = [\"lib_*.js\"]\n",
        ),
    ])
    .await;
    let mut explore = checkout.session();
    let mut hints = 0;
    for (kind, target) in [("layer", "lib"), ("layer", "app"), ("file", "lib_000.js")] {
        let answer = explore
            .explore(json!({"schemaVersion":1,"kind":kind,"target":target,"aspects":["rules"]}));
        success(&answer);
        for row in section(&answer, "rules")["rows"].as_array().unwrap() {
            let Some(next) = row["row"].get("nextCall") else {
                continue;
            };
            hints += 1;
            // #1705: the hint is an Explore call, in the session that has only Explore.
            assert_eq!(next["tool"], "trellis_explore", "{next}");
            let target = &next["arguments"]["instance"]["target"];
            assert!(
                target.get("sourceSetId").is_some() && target.get("language").is_some(),
                "{next}"
            );
            let explained = explore.explore(next["arguments"].clone());
            success(&explained);
            assert_eq!(explained["data"]["resolved"]["kind"], "rule", "{explained}");
        }
    }
    assert!(hints > 0, "no compact checker row carried a nextCall");
}

/// #1672: a page whose keys mix languages restores, from `meta.defaults`, exactly the
/// document keys and identities of the full projection. All its rows are in one source set, so
/// it names none (#1852).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_detail_compact_identities_restore_the_full_keys() {
    let checkout = Checkout::new().await;
    let mut session = checkout.session();
    let args = json!({"schemaVersion":1,"kind":"directory","target":".",
        "aspects":["declaration","references"],"limit":50});
    let compact = session.explore(args.clone());
    let mut full_args = args;
    full_args["detail"] = json!("full");
    let full = session.explore(full_args);
    success(&compact);
    success(&full);

    let declarations = section(&compact, "declaration");
    let restored = crate::explore_catalog::expanded_rows(declarations);
    let detailed = section(&full, "declaration")["rows"].as_array().unwrap();
    assert_eq!(restored.len(), detailed.len());
    let mut languages = std::collections::BTreeSet::new();
    for (row, whole) in restored.iter().zip(detailed) {
        assert_eq!(row["type"], whole["type"]);
        let document = &whole["row"]["document"];
        for field in ["path", "language"] {
            assert_eq!(row["row"][field], document[field], "{field}: {row}");
        }
        languages.insert(document["language"].as_str().unwrap().to_owned());
    }
    assert!(languages.len() > 1, "{languages:?}");
    // The default language is the most common one; the other rows state theirs.
    let default = declarations["meta"]["defaults"]["language"]
        .as_str()
        .unwrap();
    let mut stated = 0;
    for row in declarations["rows"].as_array().unwrap() {
        let language = row["row"].get("language").and_then(Value::as_str);
        assert_ne!(language, Some(default), "{row}");
        stated += usize::from(language.is_some());
    }
    assert!(
        stated > 0,
        "no row states a language other than the default"
    );

    let references = section(&compact, "references");
    let restored = crate::explore_catalog::expanded_rows(references);
    let mut detailed = section_rows(&full, "references");
    detailed.retain(|row| !crate::explore_restore::importers_row(row));
    let shared = restored.len().min(detailed.len());
    assert!(shared > 0);
    let mut checked = 0;
    for (row, whole) in restored.iter().zip(&detailed).take(shared) {
        assert_eq!(row["type"], whole["type"]);
        let ends: &[&str] = match row["type"].as_str().unwrap() {
            "reference_module" | "reference_external_package" => &["identity"],
            "reference_production" | "reference_test" => &["source", "target"],
            "reference_unresolved" => &["source"],
            _ => &[],
        };
        for end in ends {
            let (key, whole) = (&row["row"]["value"][end], &whole["row"]["value"][end]);
            for field in ["path", "package", "language"] {
                assert_eq!(key.get(field), whole.get(field), "{end}.{field}: {row}");
            }
            checked += 1;
        }
    }
    assert!(checked > 0);
}

/// #1672 review: a default restores only fields a row type carries. On a page with two
/// syntax production edges and an unresolved import, the edges take the default evidence
/// tier and the unresolved row, which has none, does not; decoding gives back the full
/// rows' values.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_detail_defaults_never_add_a_field_a_row_lacks() {
    let mut files = crate::explore_catalog::files();
    files.retain(|(path, _)| *path != "web/app.js");
    files.push((
        "web/app.js",
        "import './missing.js';\nimport {util} from './util.js';\nimport {other} from './other.js';\n\
         export function load() { util(); other(); }\n",
    ));
    files.push(("web/other.js", "export function other() {}\n"));
    let checkout = Checkout::with_files(&files).await;
    let mut session = checkout.session();
    let args = json!({"schemaVersion":1,"kind":"file","target":"web/app.js",
        "aspects":["references"]});
    let compact = session.explore(args.clone());
    let mut full_args = args;
    full_args["detail"] = json!("full");
    let full = session.explore(full_args);
    success(&compact);
    success(&full);
    let section = section(&compact, "references");
    assert_eq!(
        section["meta"]["defaults"]["evidenceTier"], "syntax",
        "{section}"
    );
    let restored = crate::explore_catalog::expanded_rows(section);
    let mut detailed = section_rows(&full, "references");
    detailed.retain(|row| !crate::explore_restore::importers_row(row));
    let (mut edges, mut unresolved) = (0, 0);
    for (row, whole) in restored.iter().zip(&detailed) {
        assert_eq!(row["type"], whole["type"]);
        let (value, whole) = (&row["row"]["value"], &whole["row"]["value"]);
        match row["type"].as_str().unwrap() {
            "reference_production" => {
                edges += 1;
                for field in ["evidenceTier", "count", "semanticSites", "omittedSites"] {
                    assert_eq!(value[field], whole[field], "{field}: {row}");
                }
                for end in ["source", "target"] {
                    for field in ["path", "package", "language"] {
                        assert_eq!(
                            value[end].get(field),
                            whole[end].get(field),
                            "{end}.{field}"
                        );
                    }
                }
            }
            "reference_unresolved" => {
                unresolved += 1;
                assert!(value.get("evidenceTier").is_none(), "{row}");
                assert!(whole.get("evidenceTier").is_none(), "{whole}");
                assert_eq!(value["reason"], whole["reason"]);
                for field in ["path", "language"] {
                    assert_eq!(value["source"].get(field), whole["source"].get(field));
                }
            }
            _ => {}
        }
    }
    assert!(
        edges >= 2 && unresolved == 1,
        "{edges} edges, {unresolved} unresolved"
    );
    // The compact edges left the shared tier out; the unresolved row never had one.
    for row in rows(section, "reference_production") {
        assert!(row["value"].get("evidenceTier").is_none(), "{row}");
    }
}

fn section_rows(answer: &Value, aspect: &str) -> Vec<Value> {
    section(answer, aspect)["rows"].as_array().unwrap().clone()
}

/// A compact row's field, or its section's default when the row leaves it out (#1672), or the
/// quiet value that a missing field stands for (#1852).
fn value(section: &Value, row: &Value, field: &str) -> Value {
    let quiet = match field {
        "freshness" => json!("fresh"),
        "disposition" => json!("resolved"),
        "boundaryReason" => json!("none"),
        _ => Value::Null,
    };
    row.get(field)
        .or_else(|| section["meta"]["defaults"].get(field))
        .cloned()
        .unwrap_or(quiet)
}

fn assert_no_proofs(value: &Value) {
    match value {
        Value::Object(fields) => {
            for (key, value) in fields {
                assert!(
                    !matches!(
                        key.as_str(),
                        "coverage"
                            | "scopeCoverage"
                            | "documents"
                            | "provenance"
                            | "provenanceId"
                            | "derivedFrom"
                            | "basisRef"
                            | "semanticBases"
                            | "semanticBasisRef"
                            | "semanticDocuments"
                            | "partialFiles"
                            | "binding"
                            | "projection"
                    ),
                    "unexpected detail {key}: {value}"
                );
                assert_no_proofs(value);
            }
        }
        Value::Array(items) => items.iter().for_each(assert_no_proofs),
        _ => {}
    }
}
