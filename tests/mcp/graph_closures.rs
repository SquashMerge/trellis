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
        self.query_id(syntax_id(self.publisher.native(), root))
    }

    fn query_id(&self, root_syntax_id: String) -> GraphQuery {
        GraphQuery {
            root_syntax_id,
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

/// The syntax ID of the one file's module.
fn module_id(native: &trellis::native_records::Artifact) -> String {
    let mut modules = native.declarations.iter();
    let module = modules.find(|d| d.kind == "module" && d.ancestors.is_empty());
    module.unwrap().syntax_id.clone()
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
            s::Language::Javascript,
            "a.js",
            "function target() {}\nconst Panel = class {\n  middle = () => target();\n  top() { this.middle(); }\n};\n",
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

/// #1886: a JavaScript or TypeScript function expression with no name is a closure, as an arrow
/// function is. With a name, it is a function of that name.
#[test]
fn unnamed_function_expressions_are_closures() {
    for (value, kind) in [
        ("function () { target(); }", "anonymousFunction"),
        ("async function () { target(); }", "anonymousFunction"),
        ("function* () { target(); }", "anonymousFunction"),
        ("function inner() { target(); }", "function"),
    ] {
        for (language, path) in [
            (s::Language::Javascript, "a.js"),
            (s::Language::Typescript, "a.ts"),
        ] {
            let publish = |text: &str, bindings: Vec<graph_fixtures::Bind>| {
                let mut spec = Spec::new(&[(path, text)]);
                spec.languages = vec![language];
                spec.bindings = bindings;
                publish(&spec)
            };
            let text = format!(
                "function target() {{}}\nconst load = {value};\nfunction boot() {{ load(); }}\n"
            );
            let published = publish(&text, vec![]);
            let owner = published
                .publisher
                .native()
                .declarations
                .iter()
                .find(|d| text[d.range.start..].starts_with(value))
                .unwrap();
            assert_eq!(owner.kind, kind, "{text}");
            if kind == "function" {
                assert_eq!(owner.name.as_deref(), Some("inner"));
                // A known limit: nothing links `inner` to the name it is the value of.
                let published = publish(
                    &text,
                    vec![bind("inner", 0, "target"), bind("boot", 0, "load")],
                );
                let callees = published.callees("load");
                assert_eq!(nodes(&callees), [("load", 0)], "{text}");
                assert!(!callees.partial, "{text}");
                let callers = published.callers("target");
                assert_eq!(nodes(&callers), [("target", 0), ("inner", 1)], "{text}");
                assert!(!callers.partial, "{text}");
                continue;
            }
            assert_eq!(owner.name, None);
            let published = publish(
                &text,
                vec![bind("anonymous#0", 0, "target"), bind("boot", 0, "load")],
            );
            let callers = published.callers("target");
            assert_eq!(
                nodes(&callers),
                [("target", 0), ("||", 1), ("load", 1), ("boot", 2)],
                "{text}"
            );
            let callees = published.callees("load");
            assert!(nodes(&callees).contains(&("target", 1)), "{text}");
            assert_eq!(callees.frontier, [], "{text}");

            // An argument belongs to the function around it.
            let text = format!(
                "function target() {{}}\nfunction each(f) {{}}\nfunction boot() {{ each({value}); }}\n"
            );
            let published = publish(&text, vec![bind("anonymous#0", 0, "target")]);
            assert_eq!(
                nodes(&published.callers("target")),
                [("target", 0), ("||", 1), ("boot", 1)],
                "{text}"
            );

            // A property's value belongs to no named function: both directions say so.
            let text = format!("function target() {{}}\nconst api = {{ load: {value} }};\n");
            let published = publish(&text, vec![bind("anonymous#0", 0, "target")]);
            for graph in [published.callers("target"), published.callees("api")] {
                let reasons: Vec<_> = graph.frontier.iter().map(|row| row.reason).collect();
                assert_eq!(reasons, [FrontierReason::Closure], "{text}");
                assert!(graph.partial, "{text}");
            }

            // Nor does a method assigned to a prototype, a name that isn't alone, or a name in a
            // static block.
            for text in [
                format!(
                    "function target() {{}}\nfunction Thing() {{}}\nThing.prototype.go = {value};\n"
                ),
                format!("function target() {{}}\nlet b;\nconst a = b = {value};\n"),
                format!(
                    "function target() {{}}\nclass C {{ static {{ const load = {value}; register(load); }} }}\n"
                ),
            ] {
                let published = publish(&text, vec![bind("anonymous#0", 0, "target")]);
                let callers = published.callers("target");
                assert_eq!(nodes(&callers), [("target", 0), ("||", 1)], "{text}");
                assert_eq!(callers.frontier[0].reason, FrontierReason::Closure);
                assert!(callers.partial, "{text}");
            }

            // A name in one still counts as a file-level name, unless something else hides it.
            // The module leaves out the calls directly in it.
            for (open, close, holder) in [("", "", "load"), ("function boot() {", "}", "boot")] {
                let body = format!("{open} const load = () => target(); register(load); {close}");
                let wrapper = value.replace("target();", &body);
                let text = format!("function target() {{}}\ndescribe({wrapper});\n");
                let published = publish(&text, vec![bind("anonymous#1", 0, "target")]);
                assert_eq!(
                    nodes(&published.callers("target")),
                    [("target", 0), ("||", 1), (holder, 1)],
                    "{text}"
                );
                if holder == "load" {
                    let query = published.query_id(module_id(published.publisher.native()));
                    let module = published.answer(&query, GraphDirection::Callees);
                    let module = module.outcome.unwrap();
                    assert!(module.partial, "{text}");
                    let mut reasons = module.frontier.iter().map(|row| row.reason);
                    assert!(reasons.any(|reason| reason == FrontierReason::Closure));
                }
            }

            let wrapper =
                value.replace("target();", "const load = () => target(); return { load };");
            let text = format!("function target() {{}}\nconst api = {wrapper};\n");
            let published = publish(&text, vec![bind("anonymous#1", 0, "target")]);
            assert_eq!(
                nodes(&published.callers("target")),
                [("target", 0), ("||", 1), ("api", 1)],
                "{text}"
            );
        }
    }
}

/// #1886: a class field is the function of its closure at file level, also in an unnamed
/// `function` around the file's code, and not in the value of another name.
#[test]
fn a_class_field_in_a_function_isnt_a_file_level_name() {
    let class = "class B { load = () => target(); } return B;";
    for (code, owner, holder) in [
        (
            format!("const api = function () {{ {class} }};"),
            "anonymous#1",
            Some("api"),
        ),
        (
            "const api = function () { return class { load = () => target(); }; };".into(),
            "anonymous#1",
            Some("api"),
        ),
        (
            format!("class A {{ api = function () {{ {class} }}; }}"),
            "anonymous#1",
            Some("api"),
        ),
        (
            format!("const api = {{ fn: function () {{ {class} }} }};"),
            "anonymous#1",
            None,
        ),
        (
            format!("(function () {{ {class} }})();"),
            "anonymous#1",
            Some("load"),
        ),
        // A named function or a method around it hides the name by itself.
        (
            format!("function api() {{ {class} }}"),
            "anonymous#0",
            Some("api"),
        ),
        (
            format!("class A {{ api() {{ {class} }} }}"),
            "anonymous#0",
            Some("api"),
        ),
    ] {
        for (language, path) in [
            (s::Language::Javascript, "a.js"),
            (s::Language::Typescript, "a.ts"),
        ] {
            let text = format!("function target() {{}}\n{code}\n");
            let mut spec = Spec::new(&[(path, &text)]);
            spec.languages = vec![language];
            spec.bindings = vec![bind(owner, 0, "target")];
            let published = publish(&spec);
            let callers = published.callers("target");
            let mut expected = vec![("target", 0), ("||", 1)];
            expected.extend(holder.map(|name| (name, 1)));
            assert_eq!(nodes(&callers), expected, "{text}");
            assert_eq!(callers.partial, holder.is_none(), "{text}");
            if code.contains("api") {
                let callees = published.callees("api");
                let linked = holder.is_some();
                assert_eq!(nodes(&callees).contains(&("target", 1)), linked, "{text}");
                let left_out = callees
                    .frontier
                    .iter()
                    .any(|row| row.reason == FrontierReason::Closure);
                assert_eq!(left_out, !linked, "{text}");
                assert_eq!(callees.partial, !linked, "{text}");
            }
        }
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
            0,
        ),
        (
            s::Language::Java,
            "A.java",
            "class A {\n  static void target() {}\n  Runnable run = () -> target();\n}\n",
            0,
        ),
        (
            s::Language::Javascript,
            "a.js",
            "function target() {}\nfunction wrap(f) {}\nconst run = wrap(() => { const inner = () => target(); });\n",
            1,
        ),
        (
            s::Language::Python,
            "a.py",
            "def target():\n    pass\nlist(map(lambda: target(), []))\n",
            0,
        ),
        // The closure ends with the name's declaration, but isn't its whole value.
        (
            s::Language::Python,
            "a.py",
            "def target():\n    pass\nentry = \"run\", lambda: target()\ndef run():\n    entry[1]()\n",
            0,
        ),
        (
            s::Language::Python,
            "a.py",
            "def target():\n    pass\nentry = fallback or lambda: target()\n",
            0,
        ),
        (
            s::Language::Python,
            "a.py",
            "def target():\n    pass\nsaved = handlers.on_click = lambda: target()\n",
            0,
        ),
        (
            s::Language::Javascript,
            "a.js",
            "function target() {}\nconst saved = handlers.onClick = () => target();\nfunction run() { handlers.onClick(); }\n",
            0,
        ),
        (
            s::Language::Javascript,
            "a.js",
            "function target() {}\nconst load = flag ? () => {} : () => target();\n",
            1,
        ),
        // Two names for one closure: neither alone is its function.
        (
            s::Language::Python,
            "a.py",
            "def target():\n    pass\na = b = lambda: target()\ndef run():\n    a()\n",
            0,
        ),
        // A name in a static block is local to it.
        (
            s::Language::Javascript,
            "a.js",
            "function target() {}\nclass C { static { const load = () => target(); register(load); } }\n",
            0,
        ),
        (
            s::Language::Typescript,
            "a.ts",
            "function target() {}\nclass C { static { const load = () => target(); register(load); } }\n",
            0,
        ),
    ];
    for (language, path, text, nested) in cases {
        let mut spec = Spec::new(&[(path, text)]);
        spec.languages = vec![language];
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

/// The calls of a closure that no named function links to the declaration it is in are left out
/// of that declaration's callees. The graph counts them in a `closure` row and is partial.
#[test]
fn callees_say_which_closure_calls_they_leave_out() {
    let js = |text: &'static str| (s::Language::Javascript, "a.js", text);
    let cases = [
        (
            (
                s::Language::Rust,
                "a.rs",
                "fn target() {}\nstatic RUN: fn() = || target();\n",
            ),
            "RUN",
            1,
        ),
        (
            (
                s::Language::Java,
                "A.java",
                "class A {\n  static void target() {}\n  Runnable run = () -> target();\n}\n",
            ),
            "run",
            1,
        ),
        // The class's own code holds the closure.
        (
            (
                s::Language::Java,
                "A.java",
                "class A {\n  static void target() {}\n  Runnable run = () -> target();\n}\n",
            ),
            "A",
            1,
        ),
        (
            js("function target() {}\nconst load = debounce(() => target());\n"),
            "load",
            1,
        ),
        // A local name isn't a function: the closure belongs to `form`.
        (
            js("function target() {}\nfunction form() { const onClick = () => target(); }\n"),
            "onClick",
            1,
        ),
        // Neither closure is the whole value.
        (
            js("function a() {}\nfunction b() {}\nconst load = flag ? () => a() : () => b();\n"),
            "load",
            2,
        ),
        (
            js(
                "function target() {}\nclass C { static { const load = () => target(); register(load); } }\n",
            ),
            "C",
            1,
        ),
        (
            (
                s::Language::Python,
                "a.py",
                "def target():\n    pass\na = b = lambda: target()\n",
            ),
            "a",
            1,
        ),
        (
            (
                s::Language::Python,
                "a.py",
                "def g():\n    pass\nload = f if c else lambda: g()\n",
            ),
            "load",
            1,
        ),
    ];
    for ((language, path, text), root, calls) in cases {
        let mut spec = Spec::new(&[(path, text)]);
        spec.languages = vec![language];
        let published = publish(&spec);
        let callees = published.callees(root);
        assert_eq!(nodes(&callees), [(root, 0)], "{text}");
        let [row] = &callees.frontier[..] else {
            panic!("one row for {root}: {:?} {text}", callees.frontier);
        };
        assert_eq!(row.reason, FrontierReason::Closure, "{text}");
        assert_eq!(row.node_id, callees.nodes[0].declaration.syntax_id);
        assert_eq!(row.omitted_calls, calls, "{text}");
        assert!(callees.partial && !callees.truncated, "{text}");
        assert_eq!(callees.hints, [] as [&str; 0], "{text}");
    }

    // Reached from a caller, also at the depth limit.
    let mut spec = Spec::new(&[(
        "a.js",
        "function target() {}\nconst load = debounce(() => target());\nfunction boot() { load(); }\n",
    )]);
    spec.languages = vec![s::Language::Javascript];
    spec.bindings = vec![bind("boot", 0, "load")];
    let published = publish(&spec);
    for depth in [1, 3] {
        let mut query = published.query("boot");
        query.depth = depth;
        let callees = published
            .answer(&query, GraphDirection::Callees)
            .outcome
            .unwrap();
        assert_eq!(nodes(&callees), [("boot", 0), ("load", 1)]);
        assert_eq!(callees.frontier.len(), 1, "{depth}");
        assert_eq!(callees.frontier[0].reason, FrontierReason::Closure);
        assert!(callees.partial, "{depth}");
    }

    // A function in between owns its closure's calls, and a class says nothing of them. A
    // local name whose closure the graph already read through its function leaves out nothing.
    let mut spec = Spec::new(&[(
        "a.js",
        "function target() {}\nclass Panel {\n  middle = () => target();\n  draw() { [1].map(() => target()); }\n}\nfunction form() { const onClick = () => target(); onClick(); }\n",
    )]);
    spec.languages = vec![s::Language::Javascript];
    spec.bindings = vec![bind("anonymous#2", 0, "target"), bind("form", 0, "onClick")];
    let published = publish(&spec);
    assert_eq!(published.callees("Panel").frontier, []);
    let form = published.callees("form");
    assert!(nodes(&form).contains(&("onClick", 1)));
    assert_eq!(form.frontier, []);
    assert!(!form.partial);
}

/// The file's module holds the closures of its own code, though no `ancestors` names it.
#[test]
fn a_file_module_says_which_closure_calls_it_leaves_out() {
    for (language, path, text, calls) in [
        (
            s::Language::Javascript,
            "a.js",
            "function target() {}\nfunction each(f) {}\neach(() => target());\n",
            1,
        ),
        (
            s::Language::Javascript,
            "a.js",
            "function target() {}\nconst load = debounce(() => target());\n",
            1,
        ),
        // One declaration, as long as the file: the closure's own.
        (s::Language::Javascript, "a.js", "() => target()", 1),
        (
            s::Language::Python,
            "a.py",
            "def target():\n    pass\neach(lambda: target())\n",
            1,
        ),
        // Named functions have these.
        (
            s::Language::Javascript,
            "a.js",
            "function target() {}\nconst load = () => target();\nfunction form() { return () => target(); }\n",
            0,
        ),
    ] {
        let mut spec = Spec::new(&[(path, text)]);
        spec.languages = vec![language];
        let published = publish(&spec);
        let mut query = published.query_id(module_id(published.publisher.native()));
        query.depth = 1;
        let callees = published
            .answer(&query, GraphDirection::Callees)
            .outcome
            .unwrap();
        let rows: Vec<_> = callees
            .frontier
            .iter()
            .filter(|row| row.reason == FrontierReason::Closure)
            .map(|row| (row.node_id == query.root_syntax_id, row.omitted_calls))
            .collect();
        let expected = if calls == 0 {
            vec![]
        } else {
            vec![(true, calls)]
        };
        assert_eq!(rows, expected, "{text}");
        assert_eq!(callees.partial, calls > 0, "{text}");
    }
}

/// A closure's calls are left out once, and only when the walk never reads them.
#[test]
fn a_left_out_call_counts_once_and_never_when_it_is_shown() {
    // `m` and `RUN` both hold the closure, and the graph has both.
    let mut spec = Spec::new(&[(
        "a.rs",
        "mod m {\n  fn target() {}\n  static RUN: fn() = || target();\n  static GO: () = RUN();\n}\n",
    )]);
    spec.bindings = vec![bind("m", 0, "RUN")];
    let published = publish(&spec);
    let callees = published.callees("m");
    assert_eq!(nodes(&callees), [("m", 0), ("RUN", 1)]);
    let [row] = &callees.frontier[..] else {
        panic!("one row: {:?}", callees.frontier);
    };
    assert_eq!(row.reason, FrontierReason::Closure);
    assert_eq!(row.node_id, callees.nodes[0].declaration.syntax_id);
    assert_eq!(row.omitted_calls, 1);
    // A byte cut keeps the row of a node it keeps, and counts the dropped edge beside it.
    let none = published
        .answer(&published.query("m"), GraphDirection::Callees)
        .prefix(0)
        .unwrap();
    assert_eq!(nodes(&none), [("m", 0)]);
    assert!(none.frontier.contains(row), "{:?}", none.frontier);
    assert_eq!(none.omitted.response_bytes, 1);

    // The class holds the closure, but its named function is `form`, which the class calls.
    let mut spec = Spec::new(&[(
        "a.js",
        "function target() {}\nfunction form() {\n  class Panel { x = form(); h = () => target(); }\n}\n",
    )]);
    spec.languages = vec![s::Language::Javascript];
    spec.bindings = vec![bind("Panel", 0, "form"), bind("anonymous#0", 0, "target")];
    let published = publish(&spec);
    let callees = published.callees("Panel");
    assert!(nodes(&callees).contains(&("target", 2)));
    assert_eq!(callees.frontier, []);
    assert!(!callees.partial);
    // At the depth limit, the call is `form`'s omission.
    let mut query = published.query("Panel");
    query.depth = 1;
    let cut = published
        .answer(&query, GraphDirection::Callees)
        .outcome
        .unwrap();
    let rows: Vec<_> = cut.frontier.iter().map(|row| row.reason).collect();
    assert_eq!(rows, [FrontierReason::Depth]);
    assert_eq!(cut.omitted.depth, 1);
}

/// A typed name whose whole value is the closure is still that function.
#[test]
fn a_typed_name_is_the_function_of_its_closure() {
    let mut spec = Spec::new(&[(
        "a.ts",
        "function target(): void {}\nconst load: (n: number) => void = async () => target();\n",
    )]);
    spec.languages = vec![s::Language::Typescript];
    spec.bindings = vec![bind("anonymous#0", 0, "target")];
    let callees = publish(&spec).callees("load");
    assert_eq!(steps(&callees), [("load", "||")]);
    assert_eq!(callees.frontier, []);
}

/// A closure that leads back to its own function, which holds it: each call is read once.
#[test]
fn a_root_closure_that_calls_its_function_counts_each_call_once() {
    let mut spec = Spec::new(&[(
        "a.rs",
        "fn each(_: impl Fn()) {}\nfn go(n: u32) { each(|| { go(n); each(|| each(|| ())); }); }\n",
    )]);
    spec.bindings = vec![
        bind("go", 0, "each"),
        bind("anonymous#0", 0, "go"),
        bind("anonymous#0", 1, "each"),
        bind("anonymous#1", 0, "each"),
    ];
    let published = publish(&spec);
    for (depth, omitted) in [(1, 1), (3, 0)] {
        let mut query = published.query("anonymous#0");
        query.depth = depth;
        let callees = published
            .answer(&query, GraphDirection::Callees)
            .outcome
            .unwrap();
        let ids: std::collections::BTreeSet<_> =
            callees.edges.iter().map(|edge| &edge.call.id).collect();
        assert_eq!(ids.len(), callees.edges.len(), "{depth}");
        assert_eq!(callees.edges.len(), 4 - omitted, "{depth}");
        assert_eq!(callees.omitted.depth, omitted as u64, "{depth}");
        // A byte cut keeps the step of each closure whose edge it keeps, and counts each
        // dropped call of a function it keeps once.
        let answer = published.answer(&query, GraphDirection::Callees);
        for count in 0..callees.edges.len() {
            let prefix = answer.prefix(count).unwrap();
            // The inner closure's calls are the root's, so only `go` can be cut with its call.
            let go = |graph: &GraphResult| {
                let mut nodes = graph.nodes.iter().map(|node| &node.declaration);
                nodes
                    .find(|node| node.name.as_deref() == Some("go"))
                    .map(|go| go.syntax_id.clone())
            };
            let dropped = callees.edges[count..]
                .iter()
                .filter(|edge| go(&prefix).is_some() || Some(&edge.from) != go(&callees).as_ref())
                .count() as u64;
            assert_eq!(prefix.omitted.response_bytes, dropped, "{depth} {count}");
            for edge in &prefix.edges {
                let root = &callees.nodes[0].declaration.syntax_id;
                let named = prefix.nodes.iter().any(|node| {
                    node.declaration.syntax_id == edge.from && node.declaration.name.is_some()
                });
                assert!(
                    edge.from == *root
                        || named
                        || prefix.contains.iter().any(|step| step.to == edge.from),
                    "{depth} {count}: a closure without its step"
                );
            }
        }
    }
}

/// The closure of a test function, as the root: its call of that function is filtered once.
#[test]
fn a_root_closure_in_a_test_counts_a_filtered_call_once() {
    let mut spec = Spec::new(&[(
        "a.rs",
        "fn each(_: impl Fn()) {}\nfn target() {}\n#[test]\nfn check() { each(|| { target(); check(); }); }\n",
    )]);
    spec.bindings = vec![
        bind("check", 0, "each"),
        bind("anonymous#0", 0, "target"),
        bind("anonymous#0", 1, "check"),
    ];
    let callees = publish(&spec).callees("anonymous#0");
    assert_eq!(nodes(&callees), [("||", 0), ("target", 1)]);
    assert_eq!((callees.edges.len(), callees.omitted.filtered), (1, 1));
}

/// A test closure in a production function: its calls are test calls, the function's own aren't.
#[test]
fn a_test_closure_in_a_production_function_is_filtered() {
    let mut spec = Spec::new(&[(
        "a.rs",
        "fn each(_: impl Fn()) {}\nfn target() {}\nfn prod() { #[cfg(test)] each(|| target()); each(|| ()); }\n",
    )]);
    spec.bindings = vec![
        bind("prod", 0, "each"),
        bind("prod", 1, "each"),
        bind("anonymous#0", 0, "target"),
    ];
    let published = publish(&spec);
    let callees = published.callees("prod");
    assert!(!nodes(&callees).contains(&("target", 1)));
    assert_eq!(callees.contains, []);
    assert_eq!(callees.omitted.filtered, 1);
    let callers = published.callers("target");
    assert_eq!(nodes(&callers), [("target", 0)]);
    assert_eq!(callers.omitted.filtered, 1);
    let mut query = published.query("prod");
    query.include_tests = true;
    let all = published
        .answer(&query, GraphDirection::Callees)
        .outcome
        .unwrap();
    assert_eq!(steps(&all), [("prod", "||")]);
    assert!(nodes(&all).contains(&("target", 1)));
}

/// A named function in a closure keeps its own calls: only a call of it links the two.
#[test]
fn a_named_function_in_a_closure_keeps_its_calls() {
    let mut spec = Spec::new(&[(
        "a.rs",
        "fn each(_: impl Fn()) {}\nfn target() {}\nfn outer() { each(|| { fn inner() { target(); } inner(); }); }\n",
    )]);
    spec.bindings = vec![
        bind("outer", 0, "each"),
        bind("inner", 0, "target"),
        bind("anonymous#0", 0, "inner"),
    ];
    let published = publish(&spec);
    let callees = published.callees("outer");
    assert_eq!(steps(&callees), [("outer", "||")]);
    assert!(nodes(&callees).contains(&("inner", 1)));
    assert!(nodes(&callees).contains(&("target", 2)));
    assert_eq!((callees.edges.len(), callees.frontier.len()), (3, 0));
    let callers = published.callers("target");
    assert_eq!(
        nodes(&callers),
        [("target", 0), ("inner", 1), ("||", 2), ("outer", 2)]
    );
    assert_eq!(callers.frontier, []);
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
    checkout_and_module(spec).await.0
}

/// The checkout, and the syntax ID of its one file's module.
async fn checkout_and_module(spec: &Spec) -> (Checkout, String) {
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
    let module = module_id(publisher.native());
    drop(publisher);
    let topology =
        TopologyRoots::isolated_for_tests(temp.path().join("cache"), temp.path().join("data"));
    (Checkout::published(temp, identity, topology).await, module)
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
    let mut session = checkout.session(ToolSet::Classic);
    let mut explorer = checkout.session(ToolSet::Default);
    let explore_schema = &advertised(OutputSchemas::Full, ToolSet::Default)[0]["outputSchema"];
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
            crate::explore_catalog::completeness(section),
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
        let explore = explorer.explore(json!({"schemaVersion":1,"target":closure,
            "kind":"symbol","aspects":["callers"],
            "detail":if compact {"compact"} else {"full"}}));
        let section = &explore["data"]["sections"][0];
        assert_eq!(section["rows"], json!([]), "{explore}");
        let completeness = crate::explore_catalog::completeness(section);
        assert_eq!(completeness["status"], "partial", "{explore}");
        if compact {
            // #1852: a code says it.
            let codes = crate::explore_catalog::codes(&explore);
            assert!(codes.contains(&"closureTarget"), "{explore}");
        } else {
            assert_eq!(completeness["truncated"], true, "{explore}");
        }
        assert_eq!(incoming["data"]["completeness"]["status"], "partial");
        assert_eq!(incoming["partial"], true);
        // With no file to search, nothing is cut: the answer says only that.
        let explore = explorer.explore(json!({"schemaVersion":1,"target":closure,
            "kind":"symbol","aspects":["callers"],"paths":["nowhere/**"],
            "detail":if compact {"compact"} else {"full"}}));
        let section = &explore["data"]["sections"][0];
        let completeness = crate::explore_catalog::completeness(section);
        assert_eq!(completeness["status"], "partial", "{explore}");
        assert_ne!(completeness["truncated"], true, "{explore}");
        let codes = crate::explore_catalog::codes(&explore);
        assert!(codes.contains(&"noFileSelected"), "{explore}");
        assert!(!codes.contains(&"closureTarget"), "{explore}");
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
    let mut session = checkout.session(ToolSet::Classic);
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

/// The call list, Explore's `callees` and the graph all say that they leave out the calls of a
/// `static`'s closure, and none is `complete`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn callees_that_leave_out_closure_calls_are_never_complete() {
    let checkout = checkout(&Spec::new(&[(
        "src/a.rs",
        "fn target() {}\nstatic RUN: fn() = || target();\n",
    )]))
    .await;
    let mut session = checkout.session(ToolSet::Classic);
    let mut explorer = checkout.session(ToolSet::Default);
    for compact in [false, true] {
        let outgoing = ask(
            &mut session,
            "trellis_outgoing_calls",
            json!({"schemaVersion":1,"lookupKey":"src/a.rs::RUN","compact":compact}),
        );
        assert_eq!(outgoing["data"]["calls"], json!([]));
        assert_eq!(outgoing["partial"], true, "{outgoing}");
        let graph = ask(
            &mut session,
            "trellis_call_graph",
            json!({"schemaVersion":1,"lookupKey":"src/a.rs::RUN","direction":"callees",
                "compact":compact}),
        );
        assert_eq!(graph["partial"], true, "{graph}");
        assert_eq!(graph["truncated"], false, "{graph}");
        let explore = explorer.explore(json!({"schemaVersion":1,"target":"src/a.rs::RUN",
            "kind":"symbol","aspects":["callees"],
            "detail":if compact {"compact"} else {"full"}}));
        let list =
            "1 call in closures that no named function links to their declaration is left out";
        let explored = crate::explore_catalog::completeness(&explore["data"]["sections"][0]);
        assert_eq!(explored["status"], "partial", "{explore}");
        if compact {
            // #1852: a code counts them, and full detail has the note.
            let left_out = json!({"code":"closureCallsLeftOut","count":1});
            let warnings = explore["warnings"].as_array().unwrap();
            assert!(warnings.contains(&left_out), "{explore}");
        } else {
            assert_eq!(explored["truncated"], true, "{explore}");
            assert_eq!(explored["note"], format!("{list}."), "{explore}");
        }
        for (completeness, note) in [
            (&outgoing["data"]["completeness"], format!("{list}.")),
            (
                &graph["data"]["completeness"],
                format!("{list} (see frontier)."),
            ),
        ] {
            assert_eq!(completeness["status"], "partial", "{completeness}");
            assert_eq!(completeness["truncated"], true, "{completeness}");
            assert_eq!(completeness["note"], json!(note), "{completeness}");
        }
    }
}

/// A file module's callees leave out the calls of its code's closures in every answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_modules_callees_are_partial_with_a_closure() {
    let mut spec = Spec::new(&[(
        "src/a.js",
        "function target() {}\nfunction each(f) {}\neach(() => target());\n",
    )]);
    spec.languages = vec![s::Language::Javascript];
    let (checkout, module) = checkout_and_module(&spec).await;
    let mut session = checkout.session(ToolSet::Classic);
    let mut explorer = checkout.session(ToolSet::Default);
    let outgoing = ask(
        &mut session,
        "trellis_outgoing_calls",
        json!({"schemaVersion":1,"symbolId":module}),
    );
    let graph = ask(
        &mut session,
        "trellis_call_graph",
        json!({"schemaVersion":1,"symbolId":module,"direction":"callees"}),
    );
    let mut arguments = json!({"schemaVersion":1,"target":module,"kind":"symbol",
        "aspects":["callees"]});
    // #1852: a compact answer has a code for it, beside the module's own unproven call.
    let short = crate::explore_short::compare(
        &mut explorer,
        arguments.clone(),
        &mut std::collections::BTreeSet::new(),
    );
    for code in ["unprovenSites", "closureCallsLeftOut"] {
        let warning = json!({"code":code,"count":1});
        let warnings = short["warnings"].as_array().unwrap();
        assert!(warnings.contains(&warning), "{warning}: {short}");
    }
    arguments["detail"] = json!("full");
    let explore = explorer.explore(arguments);
    assert_eq!(outgoing["data"]["calls"].as_array().unwrap().len(), 1);
    for completeness in [
        &outgoing["data"]["completeness"],
        &graph["data"]["completeness"],
        &explore["data"]["sections"][0]["meta"]["native"]["outgoing"]["completeness"],
    ] {
        assert_eq!(completeness["status"], "partial", "{completeness}");
        assert_eq!(completeness["truncated"], true, "{completeness}");
        let note = completeness["note"].as_str().unwrap();
        assert!(note.contains("1 call in closures"), "{note}");
    }
}

/// A closure without a measured call adds no row, but a macro in it is still a gap: neither
/// answer is `complete`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_macro_in_a_left_out_closure_keeps_callees_partial() {
    let checkout = checkout(&Spec::new(&[(
        "src/a.rs",
        "macro_rules! run { ($e:expr) => { $e }; }\nfn target() {}\nstatic RUN: fn() = || run!(target());\n",
    )]))
    .await;
    let mut session = checkout.session(ToolSet::Classic);
    let outgoing = ask(
        &mut session,
        "trellis_outgoing_calls",
        json!({"schemaVersion":1,"lookupKey":"src/a.rs::RUN"}),
    );
    let graph = ask(
        &mut session,
        "trellis_call_graph",
        json!({"schemaVersion":1,"lookupKey":"src/a.rs::RUN","direction":"callees"}),
    );
    assert_eq!(graph["data"]["result"]["frontier"], json!([]), "{graph}");
    for page in [&outgoing, &graph] {
        let completeness = &page["data"]["completeness"];
        assert_eq!(completeness["status"], "partial", "{page}");
        assert_eq!(completeness["gapDocuments"], 1, "{page}");
        assert_eq!(completeness["truncated"], false, "{page}");
    }
}

/// Pages follow the source order of a function's own calls and its closures' calls, with an
/// own call after the closure's; the last pinned page completes the list.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pages_cross_from_own_calls_to_closure_calls_and_back() {
    let mut spec = Spec::new(&[(
        "src/a.rs",
        "fn each(_: impl Fn()) {}\nfn target() {}\nfn last() {}\nfn middle() { each(|| target()); last(); }\n",
    )]);
    spec.bindings = vec![
        bind("middle", 0, "each"),
        bind("anonymous#0", 0, "target"),
        bind("middle", 1, "last"),
    ];
    let checkout = checkout(&spec).await;
    let mut session = checkout.session(ToolSet::Classic);
    let mut basis = Value::Null;
    for (offset, (text, in_closure)) in [
        ("each", Value::Null),
        ("target", json!(true)),
        ("last", Value::Null),
    ]
    .into_iter()
    .enumerate()
    {
        let mut arguments = json!({"schemaVersion":1,"lookupKey":"src/a.rs::middle","limit":1,
            "offset":offset});
        if offset > 0 {
            arguments["expectedBasis"] = basis.clone();
        }
        let page = ask(&mut session, "trellis_outgoing_calls", arguments);
        basis = page["evidenceBasis"].clone();
        let calls = page["data"]["calls"].as_array().unwrap();
        assert_eq!(calls.len(), 1, "{page}");
        assert_eq!(calls[0]["calleeText"], text, "{page}");
        assert_eq!(calls[0]["inClosure"], in_closure, "{page}");
        let status = if offset == 2 { "complete" } else { "partial" };
        assert_eq!(page["data"]["completeness"]["status"], status, "{page}");
    }
}

/// #1886: a file's top-level declarations still have the names in an unnamed `function` around
/// top-level code, and not that `function`. An arrow function hides its names (#1894).
#[test]
fn an_unnamed_function_around_top_level_code_hides_no_name() {
    let text = "(function () {
  const url = 1;
  function init() { function local() {} }
  each(function () { function deep() {} });
  each(() => { function hidden() {} });
})();
const load = function () { function inner() {} };
";
    let published = publish(&Spec::syntax_only(&[("a.js", text)]));
    let native = published.publisher.native();
    let document = (*native.declarations[0].document).clone();
    let response = published.publisher.store.evidence_response().unwrap();
    let listed = |top_level| {
        response
            .mcp_native_declarations(&document, top_level, None, &mut || Ok(()))
            .unwrap()
            .symbols
            .into_iter()
            .map(|found| found.symbol.declaration)
            .collect::<Vec<_>>()
    };
    let top: Vec<_> = listed(true)
        .into_iter()
        .map(|d| d.name.unwrap_or(d.kind))
        .collect();
    assert_eq!(top, ["url", "init", "deep", "anonymousFunction", "load"]);
    // Every declaration but the file's own module.
    assert_eq!(listed(false).len(), native.declarations.len() - 1);
}

/// #1886: a compact caller row of a call in an unnamed `function` still has the key of the
/// function around it, which works as the next target; a full row names the closure.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_callers_list_keeps_the_key_of_the_function_around_an_unnamed_one() {
    let text = "function target() {}\nfunction boot(items) { items.forEach(function () { target(); }); }\n";
    let mut spec = Spec::new(&[("a.js", text)]);
    spec.languages = vec![s::Language::Javascript];
    spec.bindings = vec![bind("anonymous#0", 0, "target")];
    let checkout = checkout(&spec).await;
    let mut session = checkout.session(ToolSet::Classic);
    // Explore's `callers` has the same compact row. No producer row has a caller here: only
    // rust-analyzer's calls in macros have one.
    let mut explore = checkout.session(ToolSet::Default);
    let explored = explore.explore(json!({"schemaVersion":1,"kind":"symbol",
        "target":"a.js::target","aspects":["callers"]}));
    let section = crate::explore_catalog::section(&explored, "callers");
    let [row] = &crate::explore_catalog::rows(section, "incoming_call")[..] else {
        panic!("one caller: {explored}");
    };
    assert_eq!(row["callerLookupKey"], "a.js::boot", "{explored}");
    assert_eq!(row["inClosure"], true, "{explored}");
    let mut callers = |compact: bool| {
        let arguments = json!({"schemaVersion":1,"lookupKey":"a.js::target","compact":compact});
        let answer = ask(&mut session, "trellis_incoming_calls", arguments);
        let rows = answer["data"]["callers"].as_array().unwrap().clone();
        assert_eq!(rows.len(), 1, "{answer}");
        rows[0].clone()
    };
    let compact = callers(true);
    assert_eq!(compact["callerLookupKey"], "a.js::boot", "{compact}");
    assert_eq!(compact["inClosure"], true, "{compact}");
    let start = text.find("function () {").unwrap();
    assert_eq!(
        callers(false)["callerDisplayKey"],
        format!("a.js#boot.anonymousFunction@{start}")
    );
}
