#![cfg(feature = "test-support")]
//! #1590: each tool's real answers validate against the small envelope `tools/list`
//! advertises by default and against its full, closed schema, and the envelope names every
//! top-level key of each answer's `data` that is not on `UNADVERTISED_DATA_KEYS` (#1698).
//! One test per tool, each on a published
//! checkout through the daemon-socket MCP session.
use crate::mcp_protocol::{
    architecture_built, classic_session, modern, next_reply, published_inactive_checkout,
    validate_structured_content,
};
use serde_json::{Value, json};
use std::io::Write;
use trellis::daemon::registry::CheckoutRegistry;

/// `low` may not depend on `high`; `src/low.rs` calls into it, so rules check has a deviation.
const RULES: &str = "version = 1\n[layers.high]\norder = 1\npaths = [\"src/high.rs\"]\n\
[layers.low]\norder = 2\npaths = [\"src/low*.rs\"]\n";

const FILES: [(&str, &str); 4] = [
    ("src/lib.rs", "mod high; mod low;\n"),
    ("src/high.rs", "pub fn target() {}\n"),
    ("src/low.rs", "pub fn run() { crate::high::target(); }\n"),
    (".trellis/rules.toml", RULES),
];

const PATCH: &str = "diff --git a/src/high.rs b/src/high.rs\n--- a/src/high.rs\n\
+++ b/src/high.rs\n@@ -1 +1 @@\n-pub fn target() {}\n+pub fn target() { crate::low::run(); }\n";

struct Session {
    client: std::os::unix::net::UnixStream,
    reader: std::io::BufReader<std::os::unix::net::UnixStream>,
    next: i64,
}

impl Session {
    fn request(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        writeln!(self.client, "{}", modern(json!(self.next), method, params)).unwrap();
        let reply = next_reply(&mut self.reader);
        assert_eq!(reply["id"], self.next, "{reply}");
        reply
    }

    /// A successful call, retried while the owner builds a core.
    fn call(&mut self, name: &str, arguments: Value) -> Value {
        loop {
            let reply = self.request(
                "tools/call",
                json!({"name":name,"arguments":arguments.clone()}),
            );
            let envelope = reply["result"]["structuredContent"].clone();
            if envelope["error"]["code"] == "building" {
                std::thread::sleep(std::time::Duration::from_millis(250));
                continue;
            }
            // Each tool's summary line is checked by its own tests; here, only success.
            assert_ne!(reply["result"]["isError"], true, "{name}: {reply}");
            assert!(envelope.get("error").is_none(), "{name}: {reply}");
            return envelope;
        }
    }

    fn symbol(&mut self, name: &str) -> Value {
        let found = self.call(
            "trellis_find_symbols",
            json!({"schemaVersion":1,"query":name}),
        );
        let symbols = found["data"]["symbols"].as_array().unwrap();
        let symbol = symbols.iter().find(|symbol| symbol["name"] == name);
        symbol.unwrap_or_else(|| panic!("no symbol {name}: {found}"))["symbolId"].clone()
    }
}

/// Call `name` with real arguments on a published checkout, and validate every answer it
/// gave against both its schemas; the session's `tools/list` must advertise the envelope.
async fn answers_fit_both_schemas(name: &str, session_id: u64) {
    let temp = tempfile::tempdir().unwrap();
    let (identity, topology) = published_inactive_checkout(temp.path(), &FILES);
    let mut registry = CheckoutRegistry::with_roots(topology);
    registry.attach_launch(session_id, &identity).unwrap();
    let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
    architecture_built(&registry, &identity).await;
    let (client, reader, thread) = classic_session(&identity, &registry, session_id, None);
    let mut session = Session {
        client,
        reader,
        next: 0,
    };
    let listed = session.request("tools/list", json!({}));
    let advertised = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == name)
        .unwrap()
        .clone();
    let envelopes: Value =
        serde_json::from_str(include_str!("../fixtures/mcp/catalog-envelope.json")).unwrap();
    let golden = envelopes
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == name);
    if let Some(golden) = golden {
        assert_eq!(&advertised, golden);
    } else {
        assert_eq!(name, "trellis_read_source");
    }
    assert!(advertised["outputSchema"].get("$defs").is_none());

    let one = |extra: Value| {
        let mut arguments = json!({"schemaVersion":1});
        for (key, value) in extra.as_object().unwrap() {
            arguments[key] = value.clone();
        }
        arguments
    };
    let calls: Vec<Value> = match name {
        "trellis_workspace_describe" => vec![one(json!({}))],
        "trellis_find_symbols" => vec![
            one(json!({"query":"target"})),
            one(json!({"query":"run","compact":true})),
        ],
        "trellis_search_symbols" => vec![
            one(json!({"query":"target"})),
            one(json!({"query":"run","compact":true})),
        ],
        "trellis_declaration" => {
            let id = session.symbol("target");
            vec![
                one(json!({"symbolId":id})),
                one(json!({"symbolId":id,"includeBody":true})),
            ]
        }
        "trellis_outgoing_calls" => vec![one(json!({"symbolId":session.symbol("run")}))],
        "trellis_incoming_calls" => vec![one(json!({"symbolId":session.symbol("target")}))],
        "trellis_read_source" => vec![one(json!({"path":"src/low.rs","startLine":1,"endLine":1}))],
        "trellis_call_graph" => vec![one(json!({"symbolId":session.symbol("run")}))],
        "trellis_references" => vec![one(json!({})), one(json!({"groupBy":"directory"}))],
        "trellis_rules_check" => vec![one(json!({}))],
        "trellis_rules_explain" => {
            let checked = session.call("trellis_rules_check", one(json!({"status":["deviates"]})));
            let row = &checked["data"]["instances"][0];
            assert!(row.is_object(), "{checked}");
            vec![one(json!({"rule":row["rule"],"target":row["target"],
                "destination":row["destination"]}))]
        }
        "trellis_show" => vec![one(json!({"view":"source","path":"src/low.rs","line":1}))],
        "trellis_endpoints" => vec![one(json!({}))],
        "trellis_rules_diff" => vec![one(json!({"patch":PATCH}))],
        "trellis_rules_for" => vec![one(json!({"paths":["src/low.rs","src/new.rs"]}))],
        "trellis_metrics" => vec![one(json!({"metric":"cognitive"}))],
        other => panic!("no recipe for {other}"),
    };
    let mut structured = Vec::new();
    for arguments in calls {
        let envelope = session.call(name, arguments);
        assert!(envelope.get("data").is_some(), "{name}: {envelope}");
        structured.push(json!({"name":name,"structuredContent":envelope,
            "advertisedSchema":advertised["outputSchema"]}));
    }
    validate_structured_content(&structured);
    drop(session);
    thread.join().unwrap().unwrap();
}

macro_rules! per_tool {
    ($($test:ident: $name:literal, $session:literal;)*) => {$(
        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn $test() {
            answers_fit_both_schemas($name, $session).await;
        }
    )*};
}

per_tool! {
    workspace_describe_answers_fit_envelope_and_full_schema: "trellis_workspace_describe", 15900;
    find_symbols_answers_fit_envelope_and_full_schema: "trellis_find_symbols", 15901;
    search_symbols_answers_fit_envelope_and_full_schema: "trellis_search_symbols", 15902;
    declaration_answers_fit_envelope_and_full_schema: "trellis_declaration", 15903;
    outgoing_calls_answers_fit_envelope_and_full_schema: "trellis_outgoing_calls", 15904;
    incoming_calls_answers_fit_envelope_and_full_schema: "trellis_incoming_calls", 15905;
    read_source_answers_fit_envelope_and_full_schema: "trellis_read_source", 15906;
    call_graph_answers_fit_envelope_and_full_schema: "trellis_call_graph", 15907;
    references_answers_fit_envelope_and_full_schema: "trellis_references", 15908;
    rules_check_answers_fit_envelope_and_full_schema: "trellis_rules_check", 15909;
    rules_explain_answers_fit_envelope_and_full_schema: "trellis_rules_explain", 15910;
    show_answers_fit_envelope_and_full_schema: "trellis_show", 15911;
    endpoints_answers_fit_envelope_and_full_schema: "trellis_endpoints", 15912;
    rules_diff_answers_fit_envelope_and_full_schema: "trellis_rules_diff", 15913;
    rules_for_answers_fit_envelope_and_full_schema: "trellis_rules_for", 15914;
    metrics_answers_fit_envelope_and_full_schema: "trellis_metrics", 15915;
}

/// Every catalog tool has its own test above.
#[test]
fn every_tool_has_an_envelope_test() {
    let source = include_str!("output_envelopes.rs");
    for name in trellis::mcp::catalog::NAMES {
        assert!(
            source.contains(&format!("\"{name}\", 159")),
            "{name} has no envelope test"
        );
    }
}
