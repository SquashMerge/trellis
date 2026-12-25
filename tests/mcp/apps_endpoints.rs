#![cfg(feature = "test-support")]
//! The call graph of a caller tree under the `app` and test filters (#851).
use crate::mcp_protocol::{
    architecture_built, modern, next_reply, published_inactive_checkout, socket_session, tool,
    validate_structured_content,
};
use serde_json::{Value, json};
use std::{fs, io::Write};
use trellis::daemon::registry::CheckoutRegistry;

/// One MCP session over a published checkout: `ask` sends a tool call and returns its
/// envelope after checking its summary and code; every envelope is validated on drop.
struct Session {
    client: std::os::unix::net::UnixStream,
    reader: std::io::BufReader<std::os::unix::net::UnixStream>,
    thread: Option<std::thread::JoinHandle<std::io::Result<()>>>,
    structured: Vec<Value>,
    next: i64,
}

impl Session {
    fn ask(&mut self, name: &str, arguments: Value, code: Option<&str>) -> Value {
        self.next += 1;
        writeln!(
            self.client,
            "{}",
            modern(
                json!(self.next),
                "tools/call",
                json!({"name":name,"arguments":arguments})
            )
        )
        .unwrap();
        let reply = next_reply(&mut self.reader);
        tool(&reply, code, true);
        let envelope = reply["result"]["structuredContent"].clone();
        self.structured
            .push(json!({"name":name,"structuredContent":envelope}));
        envelope
    }

    fn finish(mut self) {
        validate_structured_content(&self.structured);
        let thread = self.thread.take().unwrap();
        drop(self);
        thread.join().unwrap().unwrap();
    }
}

struct Checkout {
    _temp: tempfile::TempDir,
    identity: trellis::store::topology::WorkspaceIdentity,
    registry: std::sync::Arc<tokio::sync::Mutex<CheckoutRegistry>>,
    session: u64,
}

impl Checkout {
    async fn publish(files: &[(&str, &str)], rules: Option<&str>, session: u64) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let (identity, topology) = published_inactive_checkout(temp.path(), files);
        Self::activate(temp, identity, topology, rules, session).await
    }

    async fn activate(
        temp: tempfile::TempDir,
        identity: trellis::store::topology::WorkspaceIdentity,
        topology: trellis::store::topology::TopologyRoots,
        rules: Option<&str>,
        session: u64,
    ) -> Self {
        if let Some(rules) = rules {
            fs::create_dir(identity.root.join(".trellis")).unwrap();
            fs::write(identity.root.join(".trellis/rules.toml"), rules).unwrap();
        }
        let mut registry = CheckoutRegistry::with_roots(topology);
        registry.attach_launch(session, &identity).unwrap();
        let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
        architecture_built(&registry, &identity).await;
        Self {
            _temp: temp,
            identity,
            registry,
            session,
        }
    }

    fn session(&self) -> Session {
        let (client, reader, thread) =
            socket_session(&self.identity, &self.registry, self.session, None);
        Session {
            client,
            reader,
            thread: Some(thread),
            structured: Vec::new(),
            next: 0,
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn call_graph_callers_matches_fresh_incoming_sites_under_app_and_test_filters() {
    use crate::graph_fixtures::{self, bind};
    use std::collections::BTreeSet;

    let files = [
        ("src/lib.rs", "fn root() {}\nfn elsewhere() {}\n"),
        (
            "web/a.rs",
            "fn web_prod() { root(); }\n#[test]\nfn web_unit() { root(); }\n\
             fn wrong_target() { root(); }\n",
        ),
        ("admin/b.rs", "fn admin_prod() { root(); }\n"),
    ];
    let mut spec = graph_fixtures::Spec::new(&files);
    spec.bindings = vec![
        bind("web_prod", 0, "root"),
        bind("web_unit", 0, "root"),
        bind("admin_prod", 0, "root"),
        bind("wrong_target", 0, "elsewhere"),
    ];
    let temp = tempfile::tempdir().unwrap();
    let (identity, topology) = published_inactive_checkout(temp.path(), &files);
    graph_fixtures::publish_in(temp.path(), &identity.root, &spec);
    let checkout = Checkout::activate(
        temp,
        identity,
        topology,
        Some("version = 1\n[apps.web]\nroots = [\"web\"]\n[apps.admin]\nroots = [\"admin\"]\n"),
        15984,
    )
    .await;
    let mut session = checkout.session();
    let incoming = session.ask(
        "trellis_incoming_calls",
        json!({"schemaVersion":1,"lookupKey":"src/lib.rs::root"}),
        None,
    );
    assert_eq!(incoming["data"]["boundElsewhereOmitted"], 1);
    let data = &incoming["data"];
    let callers = data["callers"].as_array().unwrap();
    assert_eq!(callers.len(), 3);
    // The filters apply to each name match's stored caller before its binding is read, so
    // `filtered` also counts `wrong_target`'s site (bound elsewhere) when `app` removes it.
    for (app, tests, expected_count, filtered) in [
        (None, false, 2, 1),
        (None, true, 3, 0),
        (Some("web"), false, 1, 2),
        (Some("web"), true, 2, 1),
        (Some("admin"), true, 1, 3),
    ] {
        let mut arguments = json!({
            "schemaVersion":1,"lookupKey":"src/lib.rs::root",
            "direction":"callers","depth":1,"includeTests":tests
        });
        if let Some(app) = app {
            arguments["app"] = json!(app);
        }
        // The standalone tool does not have these two flags: apply the same file and
        // stored-role filters to its boundHere rows when comparing the two surfaces.
        let expected: BTreeSet<_> = callers
            .iter()
            .filter(|caller| {
                let document = &data["documents"][caller["doc"].as_u64().unwrap() as usize];
                let path = document["document"]["path"].as_str().unwrap();
                caller["bindingMatch"] == "boundHere"
                    && (tests || caller["callerRole"] == "production")
                    && app.is_none_or(|app| path.split('/').next() == Some(app))
            })
            .map(|caller| caller["callId"].as_str().unwrap())
            .collect();
        assert_eq!(expected.len(), expected_count);
        let reply = session.ask("trellis_call_graph", arguments, None);
        let result = &reply["data"]["result"];
        let edges = result["edges"].as_array().unwrap();
        let actual: BTreeSet<_> = edges
            .iter()
            .map(|edge| {
                assert_eq!(edge["to"], data["symbolId"]);
                assert_eq!(edge["effectiveFreshness"], "fresh");
                edge["call"]["id"].as_str().unwrap()
            })
            .collect();
        assert_eq!(actual, expected);
        assert_eq!(result["omitted"]["filtered"], filtered);
        assert_eq!(result["omitted"]["evidence"], 0);
    }
    session.finish();
}

/// #1598: at the caller depth frontier, the `app` and `includeTests` filters reject stored
/// candidates without reading them. Rejected sites count as `filtered`, with their hints;
/// `depth` counts only the kept, unread candidates.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn call_graph_callers_frontier_counts_filtered_and_kept_candidates() {
    use crate::graph_fixtures::{self, bind};

    let files = [
        ("src/lib.rs", "fn root() {}\n"),
        (
            "web/a.rs",
            "fn web_prod() { root(); }\n#[test]\nfn web_unit() { root(); }\n",
        ),
        ("admin/b.rs", "fn admin_prod() { root(); }\n"),
    ];
    let mut spec = graph_fixtures::Spec::new(&files);
    spec.bindings = vec![
        bind("web_prod", 0, "root"),
        bind("web_unit", 0, "root"),
        bind("admin_prod", 0, "root"),
    ];
    let temp = tempfile::tempdir().unwrap();
    let (identity, topology) = published_inactive_checkout(temp.path(), &files);
    graph_fixtures::publish_in(temp.path(), &identity.root, &spec);
    let checkout = Checkout::activate(
        temp,
        identity,
        topology,
        Some("version = 1\n[apps.web]\nroots = [\"web\"]\n[apps.admin]\nroots = [\"admin\"]\n"),
        15985,
    )
    .await;
    let mut session = checkout.session();
    // One kept production candidate (web_prod), one test-role candidate (web_unit) and one
    // outside the app (admin_prod), all at the depth-0 frontier.
    for (tests, depth, filtered, hints) in [
        (false, 1, 2, &["app", "includeTests"][..]),
        (true, 2, 1, &["app"][..]),
    ] {
        let reply = session.ask(
            "trellis_call_graph",
            json!({"schemaVersion":1,"lookupKey":"src/lib.rs::root","direction":"callers",
                "depth":0,"app":"web","includeTests":tests}),
            None,
        );
        let result = &reply["data"]["result"];
        assert_eq!(result["nodes"].as_array().unwrap().len(), 1, "{reply}");
        assert_eq!(result["edges"], json!([]));
        assert_eq!(result["omitted"]["depth"], depth, "{reply}");
        assert_eq!(result["omitted"]["filtered"], filtered, "{reply}");
        assert_eq!(result["omitted"]["evidence"], 0);
        let root = &result["nodes"][0]["declaration"]["syntaxId"];
        let rows: Vec<_> = result["frontier"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| {
                assert_eq!(&row["nodeId"], root);
                (
                    row["reason"].as_str().unwrap(),
                    row["omittedCalls"].as_u64().unwrap(),
                )
            })
            .collect();
        assert_eq!(rows, [("depth", depth), ("filtered", filtered)]);
        let advertised: Vec<_> = result["hints"]
            .as_array()
            .unwrap()
            .iter()
            .map(|hint| hint.as_str().unwrap())
            .collect();
        for hint in ["app", "includeTests"] {
            assert_eq!(
                advertised.contains(&hint),
                hints.contains(&hint),
                "{hint}: {advertised:?}"
            );
        }
    }
    session.finish();
}
