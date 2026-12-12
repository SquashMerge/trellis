#![cfg(feature = "test-support")]
use crate::mcp_protocol::{architecture_built, modern, published_inactive_checkout};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use trellis::daemon::registry::CheckoutRegistry;
use trellis::mcp::catalog::ToolSet;

pub(super) const RULES: &str = "version = 1\n\
[layers.server]\napp = \"srv\"\norder = 1\npaths = [\"src/**\"]\n\
[layers.web]\napp = \"web\"\norder = 2\npaths = [\"web/**\"]\n";

pub(super) fn files() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            "Cargo.toml",
            "[package]\nname = \"srv\"\nversion = \"0.1.0\"\n",
        ),
        (
            "src/lib.rs",
            "mod outside;\npub fn target() {}\npub fn caller() { target(); target(); }\n#[test]\nfn test_caller() { target(); }\n",
        ),
        ("src/outside.rs", "pub fn outside() { crate::target(); }\n"),
        (
            "tests/it.rs",
            "use srv::target;\n#[test]\nfn integration_caller() { target(); }\n",
        ),
        (
            "src/main.rs",
            "async fn health() {}\nfn router() -> Router { Router::new().route(\"/health\", get(health)) }\nfn main() {}\n",
        ),
        ("web/package.json", "{\"name\":\"web\"}\n"),
        (
            "web/app.js",
            "import {util} from './util.js';\nexport async function load() { await fetch('/health'); util(); }\n",
        ),
        ("web/util.js", "export function util() {}\n"),
        (".trellis/rules.toml", RULES),
    ]
}

pub(super) struct Checkout {
    _temp: tempfile::TempDir,
    pub identity: trellis::store::topology::WorkspaceIdentity,
    pub registry: Arc<tokio::sync::Mutex<CheckoutRegistry>>,
}

impl Checkout {
    pub async fn new() -> Self {
        Self::with_files(&files()).await
    }

    pub async fn with_files(files: &[(&str, &str)]) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let (identity, topology) = published_inactive_checkout(temp.path(), files);
        let mut registry = CheckoutRegistry::with_roots(topology);
        registry.attach_launch(1584, &identity).unwrap();
        let runtime = registry.activate(&identity.root_key).unwrap();
        let registry = Arc::new(tokio::sync::Mutex::new(registry));
        architecture_built(&registry, &identity).await;
        runtime.settled_for_tests(None).await.unwrap();
        Self {
            _temp: temp,
            identity,
            registry,
        }
    }

    pub fn session(&self, selection: ToolSet) -> Session {
        self.hooked(selection, Default::default())
    }

    pub fn hooked(
        &self,
        selection: ToolSet,
        hooks: trellis::mcp::TransportHooksForTests,
    ) -> Session {
        let (client, server) = UnixStream::pair().unwrap();
        client
            .set_read_timeout(Some(trellis::testing::HANG_BACKSTOP))
            .unwrap();
        let workspace = trellis::mcp::OpenedWorkspace::new(
            trellis::store::topology::WorkspaceIdentity::discover(
                Some(&self.identity.root),
                &self.identity.root,
            )
            .unwrap()
            .attach_marker()
            .unwrap(),
        )
        .with_tool_set(selection)
        .with_transport_hooks_for_tests(hooks)
        .with_call_workers_for_tests(Default::default());
        let registry = self.registry.clone();
        let handle = tokio::runtime::Handle::current();
        let thread = std::thread::spawn(move || {
            trellis::mcp::run_socket(workspace, server, registry, 1584, handle)
        });
        Session {
            reader: Some(BufReader::new(client.try_clone().unwrap())),
            client: Some(client),
            thread: Some(thread),
            next: 0,
        }
    }
}

pub(super) struct Session {
    client: Option<UnixStream>,
    reader: Option<BufReader<UnixStream>>,
    thread: Option<std::thread::JoinHandle<std::io::Result<()>>>,
    next: u64,
}
impl Session {
    pub fn request(&mut self, method: &str, fields: Value) -> Value {
        self.next += 1;
        writeln!(
            self.client.as_mut().unwrap(),
            "{}",
            modern(json!(self.next), method, fields)
        )
        .unwrap();
        let mut line = String::new();
        self.reader.as_mut().unwrap().read_line(&mut line).unwrap();
        if method == "tools/call" {
            assert!(line.ends_with('\n'));
            assert!(line.len() <= trellis::mcp::wire::RESPONSE_BYTES);
        }
        serde_json::from_str(&line).unwrap()
    }
    pub fn ask(&mut self, name: &str, arguments: Value) -> Value {
        let reply = self.request("tools/call", json!({"name":name,"arguments":arguments}));
        assert!(reply.get("error").is_none(), "{reply}");
        reply["result"]["structuredContent"].clone()
    }
    pub fn explore(&mut self, arguments: Value) -> Value {
        self.ask("trellis_explore", arguments)
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        if let Some(client) = self.client.take() {
            let _ = client.shutdown(std::net::Shutdown::Both);
        }
        self.reader.take();
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap().unwrap();
        }
    }
}

/// A section's rows, untagged, of one row type.
pub(super) fn rows(section: &Value, tag: &str) -> Vec<Value> {
    section["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["type"] == tag)
        .map(|row| row["row"].clone())
        .collect()
}

/// The labels an envelope or a section's `meta.labels` carries.
pub(super) fn labels(value: &Value) -> Value {
    json!({"warnings":value["warnings"],"semanticStatus":value["semanticStatus"],
        "partial":value["partial"],"truncated":value["truncated"],
        "truncationReason":value["truncationReason"]})
}

pub(super) fn section<'a>(answer: &'a Value, aspect: &str) -> &'a Value {
    assert!(answer.get("error").is_none(), "{answer}");
    answer["data"]["sections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|section| section["aspect"] == aspect)
        .unwrap_or_else(|| panic!("missing {aspect}: {answer}"))
}

pub(super) fn success(answer: &Value) {
    assert!(answer.get("error").is_none(), "{answer}");
    assert!(answer.get("basis").is_some(), "{answer}");
    assert!(answer.get("evidenceBasis").is_none(), "{answer}");
}

/// `--tools explore` lists and accepts only `trellis_explore`; other sets never list it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_catalog_lists_and_accepts_only_explore() {
    use trellis::mcp::catalog::{OutputSchemas, advertised};
    let checkout = Checkout::new().await;
    let mut explore = checkout.session(ToolSet::Explore);
    let listed = explore.request("tools/list", json!({}));
    assert_eq!(
        listed["result"]["tools"],
        json!(advertised(OutputSchemas::Envelope, ToolSet::Explore))
    );
    assert_eq!(listed["result"]["tools"].as_array().unwrap().len(), 1);
    assert_eq!(listed["result"]["tools"][0]["name"], "trellis_explore");
    let input = &listed["result"]["tools"][0]["inputSchema"];
    assert_eq!(input["properties"]["detail"]["default"], "compact");
    assert_eq!(
        input["properties"]["detail"]["enum"],
        json!(["compact", "full"])
    );
    assert_eq!(input["required"], json!(["schemaVersion", "target"]));
    for name in ["trellis_incoming_calls", "trellis_workspace_describe"] {
        let refused = explore.request(
            "tools/call",
            json!({"name":name,"arguments":{"schemaVersion":1}}),
        );
        assert_eq!(refused["error"]["code"], -32602, "{refused}");
    }
    for set in [ToolSet::Default, ToolSet::All] {
        let mut session = checkout.session(set);
        let listed = session.request("tools/list", json!({}));
        assert!(
            !listed["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["name"] == "trellis_explore")
        );
        let refused = session.request(
            "tools/call",
            json!({"name":"trellis_explore","arguments":{"schemaVersion":1,"target":"target"}}),
        );
        assert_eq!(refused["error"]["code"], -32602, "{refused}");
    }
}

/// After discovery, one call answers "who calls `target`?": the callers are in the answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_catalog_one_call_answers_a_callers_question() {
    let checkout = Checkout::new().await;
    let mut session = checkout.session(ToolSet::Explore);
    let listed = session.request("tools/list", json!({}));
    assert_eq!(listed["result"]["tools"][0]["name"], "trellis_explore");
    let reply = session.request(
        "tools/call",
        json!({"name":"trellis_explore","arguments":{"schemaVersion":1,"target":"target"}}),
    );
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    let answer = &reply["result"]["structuredContent"];
    success(answer);
    assert_eq!(
        answer["data"]["resolved"]["lookupKey"],
        "src/lib.rs::target"
    );
    let callers = section(answer, "callers");
    assert!(callers["meta"]["native"].get("coverage").is_none());
    assert!(callers["meta"]["native"].get("documents").is_none());
    let mut names: Vec<_> = rows(callers, "incoming_call")
        .iter()
        .map(|row| row["callerDisplayKey"].as_str().unwrap().to_owned())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "src/lib.rs#caller",
            "src/lib.rs#caller",
            "src/lib.rs#test_caller",
            "src/outside.rs#outside",
            "tests/it.rs#integration_caller",
        ]
    );
    assert_eq!(
        callers["page"],
        json!({"offset":0,"nextOffset":null,"total":5})
    );
    // Production and test callers keep their roles.
    let roles: std::collections::BTreeSet<_> = rows(callers, "incoming_call")
        .iter()
        .map(|row| row["callerRole"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(roles, ["production".to_owned(), "test".to_owned()].into());
    for row in rows(callers, "incoming_call") {
        assert_eq!(row["bindingMatch"], "noTarget", "{row}");
        assert_eq!(row["disposition"], "unresolved", "{row}");
        assert_eq!(row["freshness"], "fresh", "{row}");
        assert!(row["document"]["path"].is_string(), "{row}");
        assert!(row["lines"]["start"].is_number(), "{row}");
        assert!(row["callId"].is_string() && row["ownerSyntaxId"].is_string());
        assert!(
            row.get("binding").is_none() && row.get("doc").is_none(),
            "{row}"
        );
    }
    assert_eq!(answer["partial"], true, "{answer}");
    assert_eq!(callers["meta"]["labels"]["partial"], true);
}

/// Real explore answers validate against both advertised schemas: the full one
/// (`--full-output-schemas`) and the default envelope. That includes failures before
/// admission and after it, whose `currentBasis` and `currentContentHash` may be null.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_catalog_answers_and_failures_validate_against_both_schemas() {
    use trellis::mcp::catalog::{OutputSchemas, advertised};
    let full = advertised(OutputSchemas::Full, ToolSet::Explore)[0]["outputSchema"].clone();
    let envelope = advertised(OutputSchemas::Envelope, ToolSet::Explore)[0]["outputSchema"].clone();
    let checkout = Checkout::new().await;
    let mut session = checkout.session(ToolSet::Explore);
    let mut pairs = Vec::new();
    let mut codes = Vec::new();
    let requests = [
        // Rejected before admission.
        json!({"schemaVersion":1,"target":""}),
        json!({"schemaVersion":1,"target":"target","offset":0}),
        // Failed after admission.
        json!({"schemaVersion":1,"target":"no_such_thing"}),
        json!({"schemaVersion":1,"target":"targte","kind":"symbol"}),
        json!({"schemaVersion":1,"target":"$layers"}),
        json!({"schemaVersion":1,"target":"src/"}),
        json!({"schemaVersion":1,"target":"target","aspects":["callers"],"offset":99}),
        json!({"schemaVersion":1,"target":"target","expectedBasis":
            {"indexGeneration":"00000000-0000-4000-8000-000000000001","indexRevision":1}}),
        // Answers.
        json!({"schemaVersion":1,"target":"web"}),
        json!({"schemaVersion":1,"target":"src/lib.rs::target"}),
        json!({"schemaVersion":1,"target":"srv","aspects":["rules","references"]}),
    ];
    for arguments in requests {
        let compact = session.explore(arguments.clone());
        let mut explicit = arguments;
        explicit["detail"] = json!("full");
        let detailed = session.explore(explicit);
        codes.push(compact["error"]["code"].clone());
        assert_eq!(compact["error"], detailed["error"]);
        if compact.get("error").is_some() {
            assert!(compact.get("data").is_none() && detailed.get("data").is_none());
        }
        for answer in [compact, detailed] {
            pairs.push(json!({"name":"trellis_explore","structuredContent":answer,
                "fullSchema":full,"advertisedSchema":envelope}));
        }
    }
    assert_eq!(
        codes,
        [
            json!("invalid_request"),
            json!("invalid_request"),
            json!("not_found"),
            json!("not_found"),
            json!("unsupported_target"),
            json!("unsupported_target"),
            json!("range_too_large"),
            json!("revision_conflict"),
            Value::Null,
            Value::Null,
            Value::Null,
        ]
    );
    // Both null and present basis fields occur among these failures.
    let bases: Vec<_> = pairs
        .iter()
        .filter_map(|pair| pair["structuredContent"]["error"].get("currentBasis"))
        .map(Value::is_null)
        .collect();
    assert!(bases.contains(&true) && bases.contains(&false), "{bases:?}");
    crate::mcp_protocol::validate_structured_content(&pairs);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_catalog_detail_accepts_only_the_advertised_enum() {
    let checkout = Checkout::new().await;
    let mut session = checkout.session(ToolSet::Explore);
    let request = json!({"schemaVersion":1,"target":"src/lib.rs::target","aspects":["declaration"]});
    let mut default = session.explore(request.clone());
    let mut explicit = request.clone();
    explicit["detail"] = json!("compact");
    let mut compact = session.explore(explicit);
    default["requestId"] = Value::Null;
    compact["requestId"] = Value::Null;
    assert_eq!(default, compact);
    for value in [json!("FULL"), json!(""), Value::Null, json!(true), json!({})] {
        let mut invalid = request.clone();
        invalid["detail"] = value;
        let failure = session.explore(invalid);
        assert_eq!(failure["error"]["code"], "invalid_request", "{failure}");
        assert_eq!(
            failure["error"]["message"],
            "`detail` must be compact or full"
        );
        assert!(failure.get("data").is_none());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_catalog_rules_failures_are_not_partial_sections() {
    for (config, code) in [(None, "rules_not_found"), (Some("version = ["), "invalid_rules")] {
        let mut files = vec![("src/entry.rs", "pub fn entry() {}\n")];
        if let Some(config) = config {
            files.push((".trellis/rules.toml", config));
        }
        let checkout = Checkout::with_files(&files).await;
        let mut session = checkout.session(ToolSet::Explore);
        let mut arguments = json!({"schemaVersion":1,"target":"entry","kind":"symbol",
            "aspects":["declaration","rules"]});
        let compact = session.explore(arguments.clone());
        arguments["detail"] = json!("full");
        let full = session.explore(arguments);
        assert_eq!(compact["error"]["code"], code, "{compact}");
        assert_eq!(compact["error"], full["error"]);
        for answer in [compact, full] {
            assert!(answer.get("data").is_none() && answer.get("partial").is_none());
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_catalog_compact_keeps_declarations_calls_and_source_actionable() {
    let checkout = Checkout::new().await;
    let mut session = checkout.session(ToolSet::Explore);
    let answer = session.explore(json!({
        "schemaVersion":1,"target":"src/lib.rs::caller","aspects":["declaration","callees","source"]
    }));
    let declaration = &rows(section(&answer, "declaration"), "declaration")[0];
    let value = &declaration["value"];
    assert_eq!(declaration["document"]["path"], "src/lib.rs");
    assert_eq!(value["stableLookupKey"], "src/lib.rs::caller");
    assert_eq!(value["declaration"]["name"], "caller");
    assert_eq!(value["declaration"]["kind"], "function");
    assert_eq!(value["lines"], json!({"start":3,"end":3}));
    assert_eq!(value["freshness"], "fresh");
    assert!(value.get("doc").is_none() && value.get("evidence").is_none());
    assert!(value["declaration"].get("header").is_none());

    let callees = rows(section(&answer, "callees"), "outgoing_call");
    assert_eq!(callees.len(), 2);
    for call in callees {
        assert_eq!(call["document"]["path"], "src/lib.rs");
        assert_eq!(call["lines"]["start"], 3);
        assert_eq!(call["calleeText"], "target");
        assert_eq!(call["disposition"], "unresolved");
        assert_eq!(call["freshness"], "fresh");
        assert!(call.get("binding").is_none());
        let hint = &call["nativeCandidates"]["items"][0];
        assert_eq!(hint["name"], "target", "{call}");
        assert_eq!(hint["document"]["path"], "src/lib.rs");
        assert!(hint["syntaxId"].is_string());
    }
    let source = section(&answer, "source");
    let lines = rows(source, "source_line");
    assert_eq!(lines.len(), 1);
    assert_eq!(
        lines[0],
        json!({
            "path":"src/lib.rs","startLine":3,"endLine":3,
            "text":"pub fn caller() { target(); target(); }\n","freshness":"fresh"
        })
    );
    assert!(source["meta"]["source"]["contentHash"].is_string());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_catalog_compact_keeps_architecture_locations_and_verdicts() {
    let mut files = files();
    files.push((
        "web/more.js",
        "import fs from 'node:fs';\nimport other from './missing.js';\nexport const pair = [fs, other];\n",
    ));
    files.push((
        "web/util.test.js",
        "import {util} from './util.js';\nutil();\n",
    ));
    files.push((
        "loose/a.js",
        "import {util} from '../web/util.js';\nutil();\n",
    ));
    let checkout = Checkout::with_files(&files).await;
    let mut session = checkout.session(ToolSet::Explore);
    let app = session.explore(json!({
        "schemaVersion":1,"target":"web","kind":"app","limit":50,
        "aspects":["declaration","references","rules","endpoints"]
    }));
    let declaration = section(&app, "declaration");
    let membership = rows(declaration, "membership");
    let member = &membership[0];
    assert_eq!(member["app"]["app"]["name"], "web");
    assert_eq!(member["app"]["app"]["manifest"], "web/package.json");
    assert!(member["app"]["app"].get("fileCount").is_none());
    assert_eq!(member["layer"]["name"], "web");

    let references = section(&app, "references");
    assert_eq!(references["meta"]["labels"]["partial"], true);
    assert!(references["meta"]["references"]["out"]["counts"].is_object());
    assert!(
        references["meta"]["references"]["out"]
            .get("partialFiles")
            .is_none()
    );
    let modules = rows(references, "reference_module");
    assert!(modules[0]["value"]["identity"]["sid"].is_string());
    assert!(modules[0]["value"].get("provenanceId").is_none());
    let unresolved = rows(references, "reference_unresolved");
    let missing = unresolved
        .iter()
        .find(|row| row["file"]["path"] == "web/more.js")
        .unwrap();
    assert_eq!(missing["value"]["disposition"], "unresolved");
    assert_eq!(missing["value"]["site"]["freshness"], "fresh");
    assert!(missing["value"]["site"]["lines"]["start"].is_number());
    let packages = rows(references, "reference_external_package");
    assert!(
        packages
            .iter()
            .any(|row| row["value"]["identity"]["standardLibrary"] == true)
    );
    let production = rows(references, "reference_production");
    let edge = production
        .iter()
        .find(|row| row["value"]["target"]["path"] == "web/util.js")
        .unwrap();
    assert_eq!(edge["value"]["source"]["path"], "web/app.js");
    assert_eq!(edge["value"]["freshness"], "fresh");
    assert!(edge["value"]["sites"][0]["relationKind"].is_string());
    assert!(edge["value"]["sites"][0].get("provenanceId").is_none());
    assert!(
        rows(references, "reference_test")
            .iter()
            .any(|row| row["value"]["source"]["path"] == "web/util.test.js")
    );

    let rules = section(&app, "rules");
    assert!(rules["meta"]["rules"].get("semanticBases").is_none());
    assert!(rules["meta"]["rules"]["governance"]["limitations"].is_array());
    assert_eq!(rows(rules, "governance")[0]["paths"][0]["layer"]["name"], "web");
    assert!(!rows(rules, "configured_dependency").is_empty());
    assert!(!rows(rules, "observed_user").is_empty());
    let instance = &rows(rules, "rule_instance")[0];
    assert!(instance["rule"].is_string());
    assert!(instance["status"].is_string());
    assert!(instance["target"]["path"].is_string());
    assert_eq!(instance["freshness"], "fresh");
    assert!(instance["evidence"][0]["kind"].is_string());
    assert!(instance["evidence"][0].get("provenanceId").is_none());
    let package = &rows(rules, "rule_external_package")[0];
    assert!(package["identity"]["package"].is_string());
    assert!(package["evidence"][0].get("contentHash").is_none());

    assert!(
        rows(rules, "rule_test_only")
            .iter()
            .any(|row| row["target"]["path"] == "web/util.test.js")
    );
    let loose = session.explore(json!({
        "schemaVersion":1,"target":"loose/a.js","kind":"file","aspects":["rules"]
    }));
    assert!(
        rows(section(&loose, "rules"), "rule_unassigned")
            .iter()
            .any(|row| row["path"] == "loose/a.js")
    );

    let endpoint = session.explore(json!({
        "schemaVersion":1,"target":"GET /health","kind":"endpoint",
        "aspects":["declaration","callers","endpoints"]
    }));
    let handler = &rows(section(&endpoint, "declaration"), "handler")[0];
    assert_eq!(handler["path"], "src/main.rs");
    assert!(handler["lines"]["start"].is_number());
    let site = &rows(section(&endpoint, "callers"), "endpoint_site")[0]["site"];
    assert_eq!(site["path"], "web/app.js");
    assert!(site["confidence"].is_string() && site["lines"]["start"].is_number());
    let endpoint = &rows(section(&endpoint, "endpoints"), "endpoint")[0];
    assert_eq!(endpoint["method"], "GET");
    assert_eq!(endpoint["pathTemplate"], "/health");
    assert_eq!(endpoint["callSiteCount"], 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_catalog_compact_keeps_stale_binding_status_without_the_binding() {
    use crate::graph_fixtures::{Bind, Publisher, Spec, bind};
    use trellis::semantic_records::Resolution;
    let temp = tempfile::tempdir().unwrap();
    let files = [(
        "a.rs",
        "fn root() { target(); external(); }\nfn target() {}\n",
    )];
    let (identity, topology) = published_inactive_checkout(temp.path(), &files);
    let mut spec = Spec::new(&files);
    spec.bindings = vec![
        bind("root", 0, "target"),
        Bind {
            resolution: Resolution::External,
            target: None,
            ..bind("root", 1, "external")
        },
    ];
    spec.requested_version = "v2".into();
    let mut publisher = Publisher::open(temp.path(), &identity.root);
    let pin = publisher.publish(&spec);
    drop(publisher);

    let mut registry = CheckoutRegistry::with_roots(topology);
    registry.attach_launch(1584, &identity).unwrap();
    // Hold reconciliation so the published selection is served exactly as the fixture set it.
    let (release, hold) = std::sync::mpsc::channel::<()>();
    let hold = std::sync::Mutex::new(hold);
    registry.set_next_startup_hook_for_tests(Arc::new(move || {
        let _ = hold.lock().unwrap().recv_timeout(trellis::testing::HANG_BACKSTOP);
    }));
    registry.activate(&identity.root_key).unwrap();
    let checkout = Checkout {
        _temp: temp,
        identity,
        registry: Arc::new(tokio::sync::Mutex::new(registry)),
    };
    let mut session = checkout.session(ToolSet::Explore);
    for (target, aspect, tag) in [
        ("root", "callees", "outgoing_call"),
        ("target", "callers", "incoming_call"),
    ] {
        let mut arguments = json!({"schemaVersion":1,"target":target,"kind":"symbol",
            "aspects":[aspect],"expectedBasis":pin});
        let answer = session.explore(arguments.clone());
        let calls = rows(section(&answer, aspect), tag);
        assert_eq!(calls.len(), if aspect == "callees" { 2 } else { 1 });
        for call in calls {
            assert_eq!(call["freshness"], "possiblyStale", "{answer}");
            assert_eq!(call["disposition"], "staleTarget");
            assert!(call.get("binding").is_none());
            assert!(call.get("target").is_none() && call["targetId"].is_null());
        }
        assert_eq!(answer["partial"], true);
        assert!(
            answer["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|warning| warning["code"] == "staleEvidence")
        );
        arguments["detail"] = json!("full");
        let full = session.explore(arguments);
        let call = &rows(section(&full, aspect), tag)[0];
        assert_eq!(call["freshness"], "possiblyStale");
        assert!(call["binding"].is_object());
        assert!(section(&full, aspect)["meta"]["native"]["provenance"].is_array());
    }
    drop(release);
}
