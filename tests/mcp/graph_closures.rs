#![cfg(feature = "test-support")]
//! #1855: call graphs go through a closure to the named function that contains it, in both
//! directions, and Explore and the call lists agree with them at depth 1.
use crate::explore_catalog::{Checkout, Session};
use crate::graph_fixtures::{self, Publisher, Spec, bind, syntax_id};
use crate::mcp_protocol::validate_structured_content;
use serde_json::{Value, json};
use trellis::{
    graph_query::{
        BoundaryReason, FrontierReason, GraphAnswer, GraphDirection, GraphQuery, GraphResult,
    },
    mcp::catalog::{OutputSchemas, ToolSet, advertised},
    semantic_evidence as s,
    store::topology::{TopologyRoots, WorkspaceIdentity},
};

/// `top` calls `middle`, whose closure calls `target`; `outer` holds a closure in a closure.
const RUST: &str = "fn each(_: impl Fn()) {}
fn target() {}
fn middle() { each(|| target()); }
fn top() { middle(); }
fn deep() {}
fn outer() { each(|| each(|| deep())); }
";

fn rust() -> Spec {
    let mut spec = Spec::new(&[("a.rs", RUST)]);
    spec.bindings = vec![
        bind("middle", 0, "each"),
        bind("anonymous#0", 0, "target"),
        bind("top", 0, "middle"),
        bind("outer", 0, "each"),
        bind("anonymous#1", 0, "each"),
        bind("anonymous#2", 0, "deep"),
    ];
    spec
}

struct Published {
    publisher: Publisher,
    _temp: (tempfile::TempDir, tempfile::TempDir),
}

fn publish(spec: &Spec) -> Published {
    let temp = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut publisher = Publisher::open(temp.0.path(), temp.1.path());
    publisher.publish(spec);
    Published {
        publisher,
        _temp: temp,
    }
}

impl Published {
    fn query(&self, root: &str) -> GraphQuery {
        GraphQuery {
            root_syntax_id: syntax_id(self.publisher.native(), root),
            semantic_producer_id: Some(graph_fixtures::PRODUCER.into()),
            depth: 3,
            max_nodes: 150,
            max_calls: 500,
            include_external: true,
            include_tests: false,
            app_paths: None,
        }
    }

    fn answer(&self, query: &GraphQuery, direction: GraphDirection) -> GraphAnswer {
        self.publisher
            .store
            .evidence_response()
            .unwrap()
            .graph_query_directed(query, direction, None, &mut || Ok(()))
            .unwrap()
    }

    fn callers(&self, root: &str) -> GraphResult {
        let query = self.query(root);
        self.answer(&query, GraphDirection::Callers)
            .outcome
            .unwrap()
    }

    fn callees(&self, root: &str) -> GraphResult {
        let query = self.query(root);
        self.answer(&query, GraphDirection::Callees)
            .outcome
            .unwrap()
    }
}

/// Each node's name (`||` for a closure) and depth, in the answer's order.
fn nodes(result: &GraphResult) -> Vec<(&str, u64)> {
    result
        .nodes
        .iter()
        .map(|node| (name(result, &node.declaration.syntax_id), node.depth))
        .collect()
}

fn name<'a>(result: &'a GraphResult, id: &str) -> &'a str {
    result
        .nodes
        .iter()
        .find(|node| node.declaration.syntax_id == id)
        .map_or("absent", |node| {
            node.declaration.name.as_deref().unwrap_or("||")
        })
}

/// Each contains step, and each call edge with its site count.
fn steps(result: &GraphResult) -> Vec<(&str, &str)> {
    result
        .contains
        .iter()
        .map(|step| (name(result, &step.from), name(result, &step.to)))
        .collect()
}
fn calls(result: &GraphResult) -> Vec<(&str, &str, u64)> {
    result
        .edges
        .iter()
        .map(|edge| {
            (
                name(result, &edge.from),
                name(result, edge.to.as_deref().unwrap_or("")),
                edge.call_site_count,
            )
        })
        .collect()
}

#[test]
fn closures_link_callers_and_callees_through_their_function() {
    let published = publish(&rust());
    let callers = published.callers("target");
    // The closure and its function are both one call away: the step uses no level.
    assert_eq!(
        nodes(&callers),
        [("target", 0), ("||", 1), ("middle", 1), ("top", 2)]
    );
    assert_eq!(steps(&callers), [("middle", "||")]);
    // The step is not a call.
    assert_eq!(calls(&callers), [("||", "target", 1), ("top", "middle", 1)]);
    assert_eq!(callers.frontier, []);
    assert!(!callers.partial && !callers.truncated);

    let callees = published.callees("top");
    assert_eq!(
        nodes(&callees),
        [
            ("top", 0),
            ("middle", 1),
            ("each", 2),
            ("||", 1),
            ("target", 2)
        ]
    );
    assert_eq!(steps(&callees), [("middle", "||")]);
    assert_eq!(callees.edges.len(), 3);
    assert_eq!(callees.frontier, []);
    assert!(!callees.partial && !callees.truncated);

    // At depth 1 the function's own callers are its unread sites.
    let mut query = published.query("target");
    query.depth = 1;
    let shallow = published
        .answer(&query, GraphDirection::Callers)
        .outcome
        .unwrap();
    assert_eq!(nodes(&shallow), [("target", 0), ("||", 1), ("middle", 1)]);
    assert_eq!(shallow.omitted.depth, 1);
    assert_eq!(shallow.frontier.len(), 1);
    assert_eq!(name(&shallow, &shallow.frontier[0].node_id), "middle");
    // A depth cut counts the calls of the closures with the function's.
    let mut query = published.query("middle");
    query.depth = 0;
    let cut = published
        .answer(&query, GraphDirection::Callees)
        .outcome
        .unwrap();
    assert_eq!((cut.nodes.len(), cut.omitted.depth), (1, 2));
}

#[test]
fn closures_in_closures_link_to_the_same_named_function() {
    let published = publish(&rust());
    let callers = published.callers("deep");
    assert_eq!(nodes(&callers), [("deep", 0), ("||", 1), ("outer", 1)]);
    assert_eq!(steps(&callers), [("outer", "||")]);
    let callees = published.callees("outer");
    assert_eq!(steps(&callees), [("outer", "||"), ("outer", "||")]);
    assert_ne!(callees.contains[0].to, callees.contains[1].to);
    assert!(nodes(&callees).contains(&("deep", 1)));
    assert_eq!(callees.edges.len(), 3);

    // A closure asked for directly: its function on the way up, its nested closure down.
    let callers = published.callers("anonymous#0");
    assert_eq!(nodes(&callers), [("||", 0), ("middle", 0), ("top", 1)]);
    let callees = published.callees("anonymous#1");
    assert_eq!(steps(&callees), [("||", "||")]);
    assert!(nodes(&callees).contains(&("deep", 1)));
}

/// Every language's unnamed functions go through to the function around them. In JavaScript,
/// TypeScript and Python a file- or class-level name whose value is the closure is that
/// function; anywhere else a closure that no named function holds stops the walk.
#[test]
fn closures_link_in_every_indexed_language() {
    let cases = [
        (
            s::Language::Javascript,
            "a.js",
            "function each(f) {}\nfunction target() {}\nfunction middle() { each(() => target()); }\nfunction top() { middle(); }\n",
            "middle",
        ),
        (
            s::Language::Javascript,
            "a.js",
            "function each(f) {}\nfunction target() {}\nconst middle = () => { const inner = () => target(); each(inner); };\nfunction top() { middle(); }\n",
            "middle",
        ),
        (
            s::Language::Typescript,
            "a.ts",
            "function each(f: () => void) {}\nfunction target() {}\nexport const middle = (): void => each(() => target());\nfunction top() { middle(); }\n",
            "middle",
        ),
        (
            s::Language::Typescript,
            "a.ts",
            "function target() {}\nclass Panel {\n  middle = () => target();\n  top() { this.middle(); }\n}\n",
            "middle",
        ),
        (
            s::Language::Python,
            "a.py",
            "def each(f):\n    pass\ndef target():\n    pass\ndef middle():\n    each(lambda: target())\ndef top():\n    middle()\n",
            "middle",
        ),
        (
            s::Language::Python,
            "a.py",
            "def target():\n    pass\nmiddle = lambda: target()\ndef top():\n    middle()\n",
            "middle",
        ),
        (
            s::Language::Java,
            "A.java",
            "class A {\n  static void each(Runnable r) {}\n  static void target() {}\n  static void middle() { each(() -> target()); }\n  static void top() { middle(); }\n}\n",
            "middle",
        ),
    ];
    for (language, path, text, function) in cases {
        let published = publish(&Spec::syntax_only(&[(path, text)]));
        let native = published.publisher.native();
        // The closure that calls `target`.
        let mut closures: Vec<_> = native
            .declarations
            .iter()
            .filter(|d| d.kind == "anonymousFunction")
            .collect();
        closures.sort_by_key(|d| d.range.start);
        let caller = closures
            .iter()
            .position(|d| {
                native.calls.iter().any(|call| {
                    call.owner_syntax_id == d.syntax_id
                        && call.spelling.as_deref() == Some("target")
                })
            })
            .unwrap_or_else(|| panic!("no closure calls target: {text}"));
        let mut spec = Spec::new(&[(path, text)]);
        spec.languages = vec![language];
        spec.bindings = vec![
            bind(&format!("anonymous#{caller}"), 0, "target"),
            bind("top", 0, function),
        ];
        let published = publish(&spec);
        let callers = published.callers("target");
        assert_eq!(
            nodes(&callers),
            [("target", 0), ("||", 1), (function, 1), ("top", 2)],
            "{text}"
        );
        assert_eq!(steps(&callers), [(function, "||")], "{text}");
        assert_eq!(callers.frontier, [], "{text}");
        let callees = published.callees("top");
        assert!(nodes(&callees).contains(&("target", 2)), "{text}");
        assert_eq!(steps(&callees)[0], (function, "||"), "{text}");
    }
}

/// A closure that no named function holds stops a caller graph, which says so and is partial.
#[test]
fn closures_without_a_function_stop_the_walk_and_say_so() {
    let cases = [
        (
            s::Language::Rust,
            "a.rs",
            "fn target() {}\nstatic RUN: fn() = || target();\n",
        ),
        (
            s::Language::Java,
            "A.java",
            "class A {\n  static void target() {}\n  Runnable run = () -> target();\n}\n",
        ),
        (
            s::Language::Javascript,
            "a.js",
            "function target() {}\nfunction wrap(f) {}\nconst run = wrap(() => { const inner = () => target(); });\n",
        ),
        (
            s::Language::Python,
            "a.py",
            "def target():\n    pass\nlist(map(lambda: target(), []))\n",
        ),
    ];
    for (language, path, text) in cases {
        let mut spec = Spec::new(&[(path, text)]);
        spec.languages = vec![language];
        // The innermost closure is the last in source order.
        let nested = usize::from(language == s::Language::Javascript);
        spec.bindings = vec![bind(&format!("anonymous#{nested}"), 0, "target")];
        let published = publish(&spec);
        let callers = published.callers("target");
        assert_eq!(nodes(&callers), [("target", 0), ("||", 1)], "{text}");
        assert_eq!(callers.contains, [], "{text}");
        let [stop] = &callers.frontier[..] else {
            panic!("one frontier row: {:?}", callers.frontier);
        };
        assert_eq!(stop.reason, FrontierReason::Closure, "{text}");
        assert_eq!(stop.node_id, callers.nodes[1].declaration.syntax_id);
        assert_eq!(stop.omitted_calls, 0);
        assert!(callers.partial && !callers.truncated, "{text}");
        assert_eq!(callers.hints, [] as [&str; 0], "{text}");
    }
}

/// The node limit covers both ends of a contains step, `includeTests` its closures, and every
/// prefix stays closed: each edge and step it keeps hangs from a node it keeps.
#[test]
fn closures_obey_the_bounds_filters_and_prefixes() {
    let published = publish(&rust());
    let limited = |root: &str, direction, max_nodes| {
        let mut query = published.query(root);
        query.max_nodes = max_nodes;
        published.answer(&query, direction).outcome.unwrap()
    };
    // No room for the closure's function, then none for the closure itself.
    let up = limited("target", GraphDirection::Callers, 2);
    assert_eq!(nodes(&up), [("target", 0), ("||", 1)]);
    assert_eq!(up.frontier[0].reason, FrontierReason::NodeLimit);
    assert_eq!(
        up.frontier[0].target_id.as_ref(),
        Some(&syntax_id(published.publisher.native(), "middle"))
    );
    assert!(up.truncated && up.partial);
    let down = limited("middle", GraphDirection::Callees, 1);
    assert_eq!(nodes(&down), [("middle", 0)]);
    assert!(
        down.edges
            .iter()
            .all(|edge| edge.to.is_none() && edge.boundary_reason == BoundaryReason::NodeLimit)
    );
    assert_eq!(down.frontier.len(), 2);
    assert!(down.truncated);
    // The call limit counts calls alone, and names the function.
    let mut query = published.query("middle");
    query.max_calls = 0;
    let none = published
        .answer(&query, GraphDirection::Callees)
        .outcome
        .unwrap();
    assert_eq!((none.nodes.len(), none.omitted.call_limit), (1, 2));

    for (root, direction) in [
        ("target", GraphDirection::Callers),
        ("deep", GraphDirection::Callers),
        ("anonymous#0", GraphDirection::Callers),
        ("top", GraphDirection::Callees),
        ("outer", GraphDirection::Callees),
    ] {
        let answer = published.answer(&published.query(root), direction);
        let full = answer.outcome.as_ref().unwrap();
        for count in 0..full.edges.len() {
            let prefix = answer.prefix(count).unwrap();
            let kept = |id: &str| {
                prefix
                    .nodes
                    .iter()
                    .any(|node| node.declaration.syntax_id == id)
            };
            for edge in &prefix.edges {
                assert!(kept(&edge.from) && edge.to.as_deref().is_some_and(kept));
            }
            for step in &prefix.contains {
                assert!(kept(&step.from) && kept(&step.to), "{root} {count}");
            }
            for node in &prefix.nodes {
                let id = &node.declaration.syntax_id;
                if node.declaration.name.is_none() {
                    assert!(
                        prefix.contains.iter().any(|step| step.to == *id),
                        "{root} {count}: a closure without its step"
                    );
                }
                assert!(
                    full.nodes
                        .iter()
                        .any(|n| n.declaration.syntax_id == *id && n.depth <= node.depth)
                );
            }
            // A caller graph's root closure keeps its function, whose callers are left out.
            assert!(prefix.omitted.response_bytes > 0, "{root} {count}");
        }
    }

    let mut spec = Spec::new(&[(
        "a.rs",
        "fn each(_: impl Fn()) {}\nfn target() {}\n#[test]\nfn check() { each(|| target()); }\nfn root() { check(); }\n",
    )]);
    spec.bindings = vec![
        bind("check", 0, "each"),
        bind("anonymous#0", 0, "target"),
        bind("root", 0, "check"),
    ];
    let published = publish(&spec);
    let production = published.callers("target");
    assert_eq!(nodes(&production), [("target", 0)]);
    assert_eq!(production.omitted.filtered, 1);
    // A test root's own closures are its calls.
    assert_eq!(published.callees("check").omitted.filtered, 0);
    assert_eq!(published.callees("check").edges.len(), 2);
}

async fn checkout(spec: &Spec) -> Checkout {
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

fn ask(session: &mut Session, tool: &str, arguments: Value) -> Value {
    let answer = session.ask(tool, arguments);
    assert!(answer.get("error").is_none(), "{answer}");
    validate_structured_content(&[json!({"name":tool,"structuredContent":answer})]);
    answer
}

/// The calls of `middle` and the callers of `target`, asked of the graph at depth 1, the call
/// lists and Explore, are the same sites, and each answer is complete.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closures_give_the_graph_the_lists_and_explore_the_same_calls() {
    let mut spec = rust();
    spec.files = vec![("src/a.rs".into(), RUST.into())];
    let checkout = checkout(&spec).await;
    let mut session = checkout.session(ToolSet::All);
    let mut explorer = checkout.session(ToolSet::Explore);
    let explore_schema = &advertised(OutputSchemas::Full, ToolSet::Explore)[0]["outputSchema"];
    for compact in [false, true] {
        let mut graph = |key: &str, direction: &str, depth: u64| {
            ask(
                &mut session,
                "trellis_call_graph",
                json!({"schemaVersion":1,"lookupKey":key,"direction":direction,"depth":depth,
                    "includeExternal":true,"compact":compact}),
            )
        };
        let callees = graph("src/a.rs::middle", "callees", 1);
        let callers = graph("src/a.rs::target", "callers", 3);
        for (page, sites) in [(&callees, 2), (&callers, 2)] {
            let data = &page["data"];
            if page == &callers {
                assert_eq!(data["completeness"]["status"], "complete", "{page}");
                assert_eq!(page["partial"], false, "{page}");
            }
            assert_eq!(data["completeness"]["boundSites"], sites, "{page}");
            let nodes = data["result"]["nodes"].as_array().unwrap();
            let [step] = &data["result"]["contains"].as_array().unwrap()[..] else {
                panic!("one contains step: {page}");
            };
            let node = |id: &Value| {
                &nodes
                    .iter()
                    .find(|node| node["declaration"]["syntaxId"] == *id)
                    .unwrap()["declaration"]
            };
            assert_eq!(node(&step["from"])["name"], "middle");
            assert!(node(&step["from"]).get("inClosure").is_none());
            let closure = node(&step["to"]);
            assert_eq!(closure["inClosure"], true, "{page}");
            assert_eq!(closure["stableLookupKey"], "src/a.rs::middle", "{page}");
        }
        assert!(
            callers["data"]["result"]["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|node| node["declaration"]["name"] == "top")
        );

        let outgoing = ask(
            &mut session,
            "trellis_outgoing_calls",
            json!({"schemaVersion":1,"lookupKey":"src/a.rs::middle","includeExternal":true,
                "compact":compact}),
        );
        let explore = explorer.explore(json!({"schemaVersion":1,"target":"src/a.rs::middle",
            "kind":"symbol","aspects":["callees"],
            "detail":if compact {"compact"} else {"full"}}));
        validate_structured_content(&[
            json!({"name":"trellis_explore","structuredContent":explore,
            "fullSchema":explore_schema}),
        ]);
        let section = &explore["data"]["sections"][0];
        let rows: Vec<&Value> = section["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| &row["row"])
            .collect();
        let listed: Vec<&Value> = outgoing["data"]["calls"]
            .as_array()
            .unwrap()
            .iter()
            .collect();
        for calls in [&rows, &listed] {
            let marks: Vec<(&Value, &Value)> = calls
                .iter()
                .map(|call| (&call["calleeText"], &call["inClosure"]))
                .collect();
            assert_eq!(
                marks,
                [
                    (&json!("each"), &Value::Null),
                    (&json!("target"), &json!(true))
                ],
                "{outgoing} {explore}"
            );
        }
        for completeness in [
            &outgoing["data"]["completeness"],
            &section["meta"]["native"]["outgoing"]["completeness"],
        ] {
            assert_eq!(completeness["status"], "complete", "{completeness}");
            assert_eq!(completeness["boundSites"], 2, "{completeness}");
            // A nested function passed by name is not a closure: the answer states the limit.
            assert_eq!(completeness["limits"][0], "functionValues");
        }

        // The callers of the closure itself: no call names it, so the list proves nothing.
        let closure = callers["data"]["result"]["contains"][0]["to"].clone();
        let incoming = ask(
            &mut session,
            "trellis_incoming_calls",
            json!({"schemaVersion":1,"symbolId":closure,"compact":compact}),
        );
        assert_eq!(incoming["data"]["callers"], json!([]));
        assert_eq!(incoming["data"]["completeness"]["status"], "partial");
        assert_eq!(incoming["partial"], true);
    }
}

/// A caller graph that stopped at a closure is never `complete`, and its note says why.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closures_without_a_function_are_never_complete() {
    let mut spec = Spec::new(&[(
        "src/a.rs",
        "fn target() {}\nstatic RUN: fn() = || target();\n",
    )]);
    spec.bindings = vec![bind("anonymous#0", 0, "target")];
    let checkout = checkout(&spec).await;
    let mut session = checkout.session(ToolSet::All);
    for compact in [false, true] {
        let page = ask(
            &mut session,
            "trellis_call_graph",
            json!({"schemaVersion":1,"lookupKey":"src/a.rs::target","direction":"callers",
                "compact":compact}),
        );
        let data = &page["data"];
        assert_eq!(data["completeness"]["status"], "partial", "{page}");
        assert_eq!(data["completeness"]["truncated"], true, "{page}");
        assert_eq!(
            data["completeness"]["note"],
            "The walk stopped at a closure that no named function contains (see frontier).",
        );
        assert_eq!(page["partial"], true);
        assert_eq!(page["truncated"], false);
        assert_eq!(data["result"]["frontier"][0]["reason"], "closure");
        let closure = &data["result"]["nodes"][1]["declaration"];
        assert_eq!(closure["stableLookupKey"], Value::Null, "{page}");
        assert_eq!(closure["inClosure"], true, "{page}");
    }
}
