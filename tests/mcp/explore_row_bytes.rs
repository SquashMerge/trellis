#![cfg(feature = "test-support")]
//! #1672: compact Explore and call-graph pages stay well under a host's tool-output cap.
//! The fixture has the benchmark's shape: one function with 60 bound callers in nested
//! files, a function that calls 50 project functions, and module references to one file.
use crate::explore_catalog::{Checkout, rows, section, success};
use crate::graph_fixtures::{Publisher, Spec, bind};
use crate::mcp_protocol::validate_structured_content;
use serde_json::{Value, json};
use trellis::{
    mcp::catalog::{OutputSchemas, ToolSet, advertised},
    store::topology::{TopologyRoots, WorkspaceIdentity},
};

const CALLERS: usize = 60;
const CALLEES: usize = 50;
/// The page a compact 50-row section stays under (#1672).
const SECTION_BYTES: usize = 16_384;

fn caller(index: usize) -> String {
    format!("resolve_callback_variant_{index:02}")
}

pub(super) async fn checkout() -> Checkout {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("checkout");
    std::fs::create_dir_all(root.join(".git")).unwrap();
    let identity = WorkspaceIdentity::discover(Some(&root), &root)
        .unwrap()
        .attach_marker()
        .unwrap();
    let rules = "version = 1\n[apps.srv]\nroots = [\"src\"]\n\
        [layers.core]\napp = \"srv\"\norder = 1\npaths = [\"src/**\"]\n";
    let mut files = vec![
        (
            "Cargo.toml".to_owned(),
            "[package]\nname = \"srv\"\nversion = \"0.1.0\"\n".to_owned(),
        ),
        (
            "src/lib.rs".to_owned(),
            "pub mod call_selection;\npub mod graph_read;\n".to_owned(),
        ),
        (".trellis/rules.toml".to_owned(), rules.to_owned()),
    ];
    let mut selection =
        "pub fn call_disposition() {}\npub fn lookup_window() {}\npub fn classify_all() {\n"
            .to_owned();
    // One edge with fifty sites: a file that calls `lookup_window` fifty times.
    let mut hub = "use crate::call_selection::lookup_window;\n\npub fn fan_in() {\n".to_owned();
    for _ in 0..CALLEES {
        hub.push_str("    lookup_window();\n");
    }
    hub.push_str("}\n");
    files.push(("src/graph_read/hub.rs".to_owned(), hub));
    let mut modules = "pub mod hub;\n".to_owned();
    for index in 0..CALLERS {
        let name = caller(index);
        modules.push_str(&format!("pub mod sequence_callbacks_{index:02};\n"));
        files.push((
            format!("src/graph_read/sequence_callbacks_{index:02}.rs"),
            format!(
                "use crate::call_selection::call_disposition;\n\npub fn {name}() {{\n    call_disposition();\n}}\n"
            ),
        ));
        if index < CALLEES {
            selection.push_str(&format!(
                "    crate::graph_read::sequence_callbacks_{index:02}::{name}();\n"
            ));
        }
    }
    selection.push_str("}\n");
    files.push(("src/call_selection.rs".to_owned(), selection));
    files.push(("src/graph_read/mod.rs".to_owned(), modules));
    let borrowed: Vec<(&str, &str)> = files
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    let mut spec = Spec::new(&borrowed);
    spec.bindings = (0..CALLERS)
        .map(|index| bind(&caller(index), 0, "call_disposition"))
        .chain((0..CALLEES).map(|index| bind("classify_all", index, &caller(index))))
        .chain((0..CALLEES).map(|index| bind("fan_in", index, "lookup_window")))
        .collect();
    let mut publisher = Publisher::open(temp.path(), &root);
    publisher
        .store
        .mcp_prepare_virgin_queue_for_tests()
        .unwrap();
    publisher.publish(&spec);
    drop(publisher);
    let topology =
        TopologyRoots::isolated_for_tests(temp.path().join("cache"), temp.path().join("data"));
    Checkout::published(temp, identity, topology).await
}

fn bytes(value: &Value) -> usize {
    serde_json::to_vec(value).unwrap().len()
}

/// Bytes per row of one section, and the whole section's bytes, printed for the PR.
fn report(label: &str, section: &Value) -> usize {
    let rows = section["rows"].as_array().unwrap();
    let size = bytes(section);
    let row_bytes: usize = rows.iter().map(bytes).sum();
    println!(
        "{label}: {} rows, section {size} B, {} B per row",
        rows.len(),
        row_bytes / rows.len().max(1)
    );
    if std::env::var_os("DUMP_1672").is_some() {
        println!("DUMP {label} meta: {}", section["meta"]);
        for row in rows.iter().take(2) {
            println!("DUMP {label} row: {row}");
        }
    }
    size
}

fn explore(session: &mut crate::explore_catalog::Session, mut args: Value, full: bool) -> Value {
    if full {
        args["detail"] = json!("full");
    }
    let answer = session.explore(args);
    validated(&answer);
    answer
}

fn validated(answer: &Value) {
    success(answer);
    let schema = |schemas| advertised(schemas, ToolSet::Default)[0]["outputSchema"].clone();
    validate_structured_content(
        &[json!({"name":"trellis_explore","structuredContent":answer,
        "fullSchema":schema(OutputSchemas::Full),"advertisedSchema":schema(OutputSchemas::Envelope)})],
    );
}

/// A full-detail answer and the bytes of its whole `tools/call` reply on the wire,
/// trailing LF included.
fn full_on_wire(session: &mut crate::explore_catalog::Session, mut args: Value) -> (Value, usize) {
    args["detail"] = json!("full");
    let (answer, wire) = session.explore_wire(args);
    validated(&answer);
    (answer, wire)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_row_bytes_fifty_callers_fit_a_small_page() {
    let checkout = checkout().await;
    let mut session = checkout.paused_session(ToolSet::Default).await;
    let args = json!({"schemaVersion":1,"kind":"symbol",
        "target":"src/call_selection.rs::call_disposition","aspects":["callers"],"limit":50});
    let compact = explore(&mut session, args.clone(), false);
    let full = explore(&mut session, args, true);
    let callers = section(&compact, "callers");
    let size = report("callers compact", callers);
    report("callers full", section(&full, "callers"));
    assert_eq!(callers["page"]["nextOffset"], 50, "{callers}");
    let incoming = rows(callers, "incoming_call");
    assert_eq!(incoming.len(), 50);
    assert!(size < SECTION_BYTES, "callers section {size} B: {callers}");
    // Everything an agent acts on is on the row; the shared values are written once.
    let defaults = &callers["meta"]["defaults"];
    // A fresh row says nothing about freshness, and its key starts with its path (#1852).
    assert!(defaults.get("freshness").is_none(), "{defaults}");
    assert_eq!(defaults["evidenceTier"], "semantic", "{defaults}");
    assert_eq!(defaults["bindingMatch"], "boundHere", "{defaults}");
    assert_eq!(defaults["type"], "incoming_call", "{defaults}");
    for row in &incoming {
        assert!(row.get("path").is_none(), "{row}");
        assert_eq!(row["line"], 4, "{row}");
        assert!(
            row["callerLookupKey"]
                .as_str()
                .unwrap()
                .contains("::resolve_callback_variant_")
        );
        for field in [
            "bindingMatch",
            "callId",
            "ownerSyntaxId",
            "callerDisplayKey",
            "targetId",
            "target",
            "range",
            "calleeRange",
            "lines",
            "document",
            "freshness",
            "evidenceTier",
            "matchedBy",
        ] {
            assert!(row.get(field).is_none(), "{field}: {row}");
        }
    }
    // Full detail is the inherited DTO.
    let detailed = rows(section(&full, "callers"), "incoming_call");
    assert!(detailed[0]["callId"].is_string() && detailed[0]["range"].is_object());
    assert!(detailed[0]["callerDisplayKey"].is_string());
    assert!(section(&full, "callers")["meta"].get("defaults").is_none());
}

/// The 51,200-byte tool-output cap of a code-mode host (OpenCode), and the bytes a
/// full-detail Explore reply stays within on the wire, JSON-RPC frame and LF (#1699).
const HOST_CAP: usize = 51_200;
const FULL_FRAME: usize = 49_152;
const _: () = assert!(FULL_FRAME < HOST_CAP);

/// #1699: a full-detail callers page stays under the host cap, at the default limit and at
/// `limit:50`. Rows past the frame are cut: the section's `nextOffset` and an `over_budget`
/// omission name where the next page starts, and that page continues there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_row_bytes_full_detail_callers_stay_under_the_host_cap() {
    let checkout = checkout().await;
    let mut session = checkout.paused_session(ToolSet::Default).await;
    let target = "src/call_selection.rs::call_disposition";
    let args = json!({"schemaVersion":1,"kind":"symbol","target":target,"aspects":["callers"]});
    let (default, size) = full_on_wire(&mut session, args);
    let callers = section(&default, "callers");
    report("callers full, default limit", callers);
    assert!(size <= FULL_FRAME, "full default reply {size} B");
    assert_eq!(rows(callers, "incoming_call").len(), 6, "{callers}");
    assert_eq!(callers["page"]["nextOffset"], 6);

    let page = |offset: u64| {
        json!({"schemaVersion":1,"kind":"symbol","target":target,"aspects":["callers"],
            "limit":50,"offset":offset})
    };
    let (first, size) = full_on_wire(&mut session, page(0));
    let callers = section(&first, "callers");
    let cut = rows(callers, "incoming_call").len();
    report("callers full, limit 50", callers);
    println!("full limit 50: {cut} rows, reply {size} B on the wire");
    assert!(size <= FULL_FRAME, "full limit:50 reply {size} B");
    // Fifty full rows don't fit; the page is cut by bytes, not by the limit.
    assert!(cut > 6 && cut < 50, "{cut} rows");
    assert_eq!(callers["page"]["nextOffset"], cut, "{callers}");
    assert_eq!(callers["page"]["total"], CALLERS);
    assert_eq!(first["truncated"], true);
    assert_eq!(first["truncationReason"], "response_bytes");
    let omitted = first["data"]["omitted"].as_array().unwrap();
    assert!(
        omitted.contains(&json!({"aspect":"callers","reason":"over_budget",
            "offset":cut,"count":CALLERS - cut})),
        "{omitted:?}"
    );
    // The next page starts where the cut left off and repeats no caller.
    let (second, size) = full_on_wire(&mut session, page(cut as u64));
    let next = section(&second, "callers");
    assert!(size <= FULL_FRAME, "full continuation reply {size} B");
    assert_eq!(next["page"]["offset"], cut);
    let ids = |section: &Value| -> Vec<Value> {
        rows(section, "incoming_call")
            .iter()
            .map(|row| row["callId"].clone())
            .collect()
    };
    let (before, after) = (ids(callers), ids(next));
    assert!(!after.is_empty());
    assert!(
        after
            .iter()
            .all(|id| id.is_string() && !before.contains(id))
    );
    // A compact page keeps the wire bound and all fifty rows.
    let compact = explore(&mut session, page(0), false);
    assert_eq!(
        rows(section(&compact, "callers"), "incoming_call").len(),
        50
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_row_bytes_fifty_callees_fit_a_small_page() {
    let checkout = checkout().await;
    let mut session = checkout.paused_session(ToolSet::Default).await;
    let args = json!({"schemaVersion":1,"kind":"symbol",
        "target":"src/call_selection.rs::classify_all","aspects":["callees"],"limit":50});
    let compact = explore(&mut session, args.clone(), false);
    let full = explore(&mut session, args, true);
    let callees = section(&compact, "callees");
    let size = report("callees compact", callees);
    report("callees full", section(&full, "callees"));
    let outgoing = rows(callees, "outgoing_call");
    assert_eq!(outgoing.len(), CALLEES);
    assert!(size < SECTION_BYTES, "callees section {size} B: {callees}");
    // Every call is in the root's file, the section's default path.
    assert_eq!(callees["meta"]["defaults"]["path"], "src/call_selection.rs");
    for row in &outgoing {
        assert!(row.get("path").is_none(), "{row}");
        assert!(row.get("disposition").is_none(), "{row}");
        assert!(row["target"]["syntaxId"].is_string(), "{row}");
        for field in ["callId", "ownerSyntaxId", "targetId", "range", "ordinal"] {
            assert!(row.get(field).is_none(), "{field}: {row}");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_row_bytes_references_and_members_fit_a_small_page() {
    let checkout = checkout().await;
    let mut session = checkout.session(ToolSet::Default);
    let args = json!({"schemaVersion":1,"kind":"file","target":"src/call_selection.rs",
        "aspects":["references"],"limit":1});
    let compact = explore(&mut session, args.clone(), false);
    let full = explore(&mut session, args, true);
    let references = section(&compact, "references");
    report("references compact", references);
    report("references full", section(&full, "references"));
    // One page, fitted by its 24 KiB target, of the file's incoming edges from the
    // sixty caller files. The support modules come first, so take the page with most edges.
    let query = |offset: u64| {
        json!({"schemaVersion":1,"kind":"file","target":"src/call_selection.rs",
            "aspects":["references"],"paths":["src/graph_read/**"],"limit":1,"offset":offset})
    };
    let mut offset = Some(0);
    let mut pages = Vec::new();
    while let Some(at) = offset {
        let answer = explore(&mut session, query(at), false);
        let page = section(&answer, "references").clone();
        let edges = rows(&page, "reference_production");
        offset = page["page"]["nextOffset"].as_u64();
        pages.push((page, edges));
    }
    let (page, edges) = pages
        .into_iter()
        .max_by_key(|(_, edges)| edges.len())
        .unwrap();
    let size = report("one references page of edges", &page);
    let edge_bytes: usize = edges.iter().map(bytes).sum();
    println!(
        "one references page: {} edges, {edge_bytes} B of edges",
        edges.len()
    );
    // Measured on this one page: fifty such edges fit the 24 KiB page target.
    assert!(edges.len() >= 30, "{} edges on one page", edges.len());
    assert!(size <= 24_576, "references page {size} B");
    assert!(
        edge_bytes * 50 / edges.len() <= 24_576,
        "{} B per edge",
        edge_bytes / edges.len()
    );
    // The edges' common target, the selected file, is the section default.
    assert_eq!(
        page["meta"]["defaults"]["target"]["path"],
        "src/call_selection.rs"
    );
    for edge in &edges {
        let value = &edge["value"];
        assert!(edge.get("file").is_none() && value["source"]["path"].is_string());
        assert!(value["source"].get("sid").is_none(), "{edge}");
        assert!(value.get("target").is_none(), "{edge}");
        assert!(
            value["kindCounts"]
                .as_object()
                .unwrap()
                .values()
                .all(|count| count != 0)
        );
    }
    for header in ["out", "in"] {
        let header = &references["meta"]["references"][header];
        assert!(header.get("limitations").is_none(), "{header}");
        assert!(header["limits"].is_array(), "{header}");
    }
    let detailed = section(&full, "references");
    assert!(detailed["meta"]["references"]["in"]["limitations"].is_array());

    // One edge with fifty sampled sites.
    let args = json!({"schemaVersion":1,"kind":"file","target":"src/graph_read/hub.rs",
        "aspects":["references"],"limit":50});
    let compact = explore(&mut session, args.clone(), false);
    let full = explore(&mut session, args, true);
    let references = section(&compact, "references");
    let size = report("fifty-site references compact", references);
    report("fifty-site references full", section(&full, "references"));
    let edge = rows(references, "reference_production")
        .into_iter()
        .find(|edge| edge["value"]["target"]["path"] == "src/call_selection.rs")
        .unwrap();
    let sites = edge["value"]["sites"].as_array().unwrap();
    assert_eq!(sites.len(), 50, "{edge}");
    assert!(
        size < SECTION_BYTES,
        "fifty-site references section {size} B"
    );
    for site in sites {
        assert!(site["line"].is_number(), "{site}");
        assert_eq!(
            site["ownerLookupKey"], "src/graph_read/hub.rs::fan_in",
            "{site}"
        );
        for field in [
            "range",
            "lines",
            "callId",
            "caller",
            "owner",
            "ownerSyntaxId",
        ] {
            assert!(site.get(field).is_none(), "{field}: {site}");
        }
    }

    let args = json!({"schemaVersion":1,"kind":"directory","target":"src/graph_read",
        "aspects":["declaration"],"limit":50});
    let compact = explore(&mut session, args.clone(), false);
    let full = explore(&mut session, args, true);
    let declaration = section(&compact, "declaration");
    let size = report("directory declaration compact", declaration);
    report("directory declaration full", section(&full, "declaration"));
    assert_eq!(
        declaration["rows"].as_array().unwrap().len(),
        50,
        "{declaration}"
    );
    assert!(size < SECTION_BYTES, "declaration section {size} B");
    let members = rows(declaration, "membership");
    assert!(!members.is_empty());
    // Every member is in app `srv` and layer `core`, the section's defaults.
    let defaults = &declaration["meta"]["defaults"];
    assert_eq!(defaults["app"], "srv", "{defaults}");
    assert_eq!(defaults["layer"], "core", "{defaults}");
    for member in &members {
        assert!(member.get("app").is_none() && member.get("layer").is_none());
        assert!(member["path"].is_string(), "{member}");
    }
    let detailed = rows(section(&full, "declaration"), "membership");
    assert!(detailed[0]["layer"]["identity"]["configuration"].is_object());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_row_bytes_compact_call_graph_fits_a_small_page() {
    let checkout = checkout().await;
    let mut session = checkout.session(ToolSet::Classic);
    let mut args = json!({"schemaVersion":1,"lookupKey":"src/call_selection.rs::classify_all",
        "depth":1,"maxNodes":51,"maxCalls":50,"compact":true});
    let compact = session.ask("trellis_call_graph", args.clone());
    args["compact"] = json!(false);
    let full = session.ask("trellis_call_graph", args);
    validate_structured_content(&[
        json!({"name":"trellis_call_graph","structuredContent":compact}),
        json!({"name":"trellis_call_graph","structuredContent":full}),
    ]);
    let result = &compact["data"]["result"];
    let edges = result["edges"].as_array().unwrap();
    let nodes = result["nodes"].as_array().unwrap();
    assert_eq!(edges.len(), CALLEES, "{compact}");
    assert_eq!(nodes.len(), CALLEES + 1);
    let (edge_bytes, node_bytes) = (bytes(&json!(edges)), bytes(&json!(nodes)));
    println!(
        "call graph compact: {} edges {edge_bytes} B, {} nodes {node_bytes} B; full response {} B, compact response {} B",
        edges.len(),
        nodes.len(),
        bytes(&full),
        bytes(&compact)
    );
    if std::env::var_os("DUMP_1672").is_some() {
        println!("DUMP graph defaults: {}", result["defaults"]);
        println!("DUMP graph edge: {}", edges[0]);
        println!("DUMP graph node: {}", nodes[1]);
    }
    // Fifty edges, and fifty-one nodes, each stay under the small page.
    assert!(edge_bytes < SECTION_BYTES, "graph edges {edge_bytes} B");
    assert!(node_bytes < SECTION_BYTES, "graph nodes {node_bytes} B");
    assert_eq!(result["defaults"]["effectiveFreshness"], "fresh");
    for edge in edges {
        assert!(edge["from"].is_string() && edge["to"].is_string());
        assert_eq!(edge["resolution"], "resolved");
        assert!(edge["call"]["spelling"].is_string(), "{edge}");
        for field in ["id", "ordinal", "ownerSyntaxId", "range", "calleeRange"] {
            assert!(edge["call"].get(field).is_none(), "{field}: {edge}");
        }
        assert!(edge.get("effectiveFreshness").is_none(), "{edge}");
    }
    for node in nodes {
        let declaration = &node["declaration"];
        assert!(declaration["syntaxId"].is_string() && declaration["path"].is_string());
        assert!(declaration["stableLookupKey"].is_string(), "{node}");
        for field in ["document", "range"] {
            assert!(declaration.get(field).is_none(), "{field}: {node}");
        }
    }
}
