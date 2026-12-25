#![cfg(feature = "test-support")]
//! #1855: a closure's calls belong to the named function that contains it, among its callees and
//! as a caller; the calls of a closure that no named function holds are counted, not listed.
use crate::callees::{Callees, callees};
use crate::explore_catalog::{Checkout, Session};
use crate::graph_fixtures::{self, Publisher, Spec, bind, syntax_id};
use crate::mcp_protocol::validate_structured_content;
use serde_json::{Value, json};
use trellis::{
    mcp::catalog::{OutputSchemas, advertised},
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
    fn callees_of(&self, id: &str) -> Callees {
        let store = &self.publisher.store;
        let head = store.index_baseline().unwrap();
        callees(store, head, Some(graph_fixtures::PRODUCER), id).unwrap()
    }

    fn callees(&self, name: &str) -> Callees {
        self.callees_of(&syntax_id(self.publisher.native(), name))
    }

    /// The function that Explore names for each caller of `target`: a closure's own function,
    /// or `None` when no named function holds the closure.
    fn callers_of_target(&self) -> Vec<Option<String>> {
        let read = self.publisher.store.evidence_response().unwrap();
        let target = syntax_id(self.publisher.native(), "target");
        let incoming = read
            .mcp_native_incoming(
                &target,
                None,
                Some(graph_fixtures::PRODUCER),
                None,
                &mut || Ok(()),
            )
            .unwrap()
            .unwrap();
        let head = self.publisher.store.index_baseline().unwrap();
        let callers: Vec<_> = incoming.relation.calls.iter().map(|c| &c.caller).collect();
        let keys = read
            .mcp_closure_lookup_keys(callers.iter().copied(), head)
            .unwrap();
        callers
            .iter()
            .map(|caller| {
                keys.get(&caller.syntax_id)
                    .map(|key| key.rsplit(['.', ':', '#']).next().unwrap().to_owned())
            })
            .collect()
    }
}

/// The calls' callee texts, in source order.
fn listed(callees: &Callees) -> Vec<&str> {
    callees
        .calls
        .iter()
        .map(|call| call.spelling.as_deref().unwrap_or("?"))
        .collect()
}

/// The syntax ID of the one file's module.
fn module_id(native: &trellis::native_records::Artifact) -> String {
    let mut modules = native.declarations.iter();
    let module = modules.find(|d| d.kind == "module" && d.ancestors.is_empty());
    module.unwrap().syntax_id.clone()
}

/// Every language's unnamed functions go through to the function around them. In JavaScript,
/// TypeScript and Python a file- or class-level name whose value is the closure is that
/// function; anywhere else a closure that no named function holds has none.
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
        // A typed name whose whole value is the closure.
        (
            s::Language::Typescript,
            "a.ts",
            "function target(): void {}\nconst middle: (n: number) => void = async () => target();\nfunction top() { middle(1); }\n",
            "middle",
        ),
        // A closure in a closure.
        (
            s::Language::Rust,
            "a.rs",
            "fn each(_: impl Fn()) {}\nfn target() {}\nfn middle() { each(|| each(|| target())); }\nfn top() { middle(); }\n",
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
        assert_eq!(
            published.callers_of_target(),
            [Some(function.to_owned())],
            "{text}"
        );
        let callees = published.callees(function);
        assert!(listed(&callees).contains(&"target"), "{text}");
        assert_eq!(callees.left_out, 0, "{text}");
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
            let publish = |text: &str, owner: &str| {
                let mut spec = Spec::new(&[(path, text)]);
                spec.languages = vec![language];
                spec.bindings = vec![bind(owner, 0, "target")];
                publish(&spec)
            };
            let text = format!("function target() {{}}\nconst load = {value};\n");
            let named = kind == "function";
            let published = publish(&text, if named { "inner" } else { "anonymous#0" });
            let native = published.publisher.native();
            let mut declarations = native.declarations.iter();
            let owner = declarations
                .find(|d| text[d.range.start..].starts_with(value))
                .unwrap();
            assert_eq!(owner.kind, kind, "{text}");
            assert_eq!(owner.name.as_deref(), named.then_some("inner"), "{text}");
            let callees = published.callees("load");
            assert_eq!(callees.left_out, 0, "{text}");
            if named {
                // A known limit: nothing links `inner` to the name it is the value of.
                assert!(listed(&callees).is_empty(), "{text}");
                assert_eq!(listed(&published.callees("inner")), ["target"], "{text}");
                continue;
            }
            assert_eq!(listed(&callees), ["target"], "{text}");
            assert_eq!(
                published.callers_of_target(),
                [Some("load".into())],
                "{text}"
            );

            // An argument belongs to the function around it.
            let text = format!(
                "function target() {{}}\nfunction each(f) {{}}\nfunction boot() {{ each({value}); }}\n"
            );
            assert_eq!(
                publish(&text, "anonymous#0").callers_of_target(),
                [Some("boot".into())],
                "{text}"
            );

            // A property's value belongs to no named function: both directions say so.
            let text = format!("function target() {{}}\nconst api = {{ load: {value} }};\n");
            let published = publish(&text, "anonymous#0");
            assert_eq!(published.callers_of_target(), [None], "{text}");
            assert_eq!(published.callees("api").left_out, 1, "{text}");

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
                assert_eq!(
                    publish(&text, "anonymous#0").callers_of_target(),
                    [None],
                    "{text}"
                );
            }

            // A name in one still counts as a file-level name, unless something else hides it.
            for (open, close, holder) in [("", "", "load"), ("function boot() {", "}", "boot")] {
                let body = format!("{open} const load = () => target(); register(load); {close}");
                let wrapper = value.replace("target();", &body);
                let text = format!("function target() {{}}\ndescribe({wrapper});\n");
                assert_eq!(
                    publish(&text, "anonymous#1").callers_of_target(),
                    [Some(holder.into())],
                    "{text}"
                );
            }

            let wrapper =
                value.replace("target();", "const load = () => target(); return { load };");
            let text = format!("function target() {{}}\nconst api = {wrapper};\n");
            assert_eq!(
                publish(&text, "anonymous#1").callers_of_target(),
                [Some("api".into())],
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
            assert_eq!(
                published.callers_of_target(),
                [holder.map(str::to_owned)],
                "{text}"
            );
            if code.contains("api") {
                let callees = published.callees("api");
                let linked = holder.is_some();
                assert_eq!(listed(&callees).contains(&"target"), linked, "{text}");
                assert_eq!(callees.left_out, usize::from(!linked), "{text}");
            }
        }
    }
}

/// A closure that no named function holds calls for itself: no function is named for it.
#[test]
fn closures_without_a_function_name_none() {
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
        assert_eq!(published.callers_of_target(), [None], "{text}");
    }
}

/// The calls of a closure that no named function links to the declaration it is in are left out
/// of that declaration's callees, and counted.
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
        assert!(!listed(&callees).contains(&"target"), "{text}");
        assert_eq!(callees.left_out, calls, "{root}: {text}");
    }

    // A function in between owns its closure's calls, and a class says nothing of them. A
    // function has the calls of a closure that a local name in it holds.
    let mut spec = Spec::new(&[(
        "a.js",
        "function target() {}\nclass Panel {\n  middle = () => target();\n  draw() { [1].map(() => target()); }\n}\nfunction form() { const onClick = () => target(); onClick(); }\n",
    )]);
    spec.languages = vec![s::Language::Javascript];
    let published = publish(&spec);
    assert_eq!(published.callees("Panel").left_out, 0);
    let form = published.callees("form");
    assert_eq!(listed(&form), ["target", "onClick"]);
    assert_eq!(form.left_out, 0);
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
        let module = module_id(published.publisher.native());
        assert_eq!(published.callees_of(&module).left_out, calls, "{text}");
    }
}

/// A named function in a closure keeps its own calls, and the closure's go to the outer one.
#[test]
fn a_named_function_in_a_closure_keeps_its_calls() {
    let published = publish(&Spec::new(&[(
        "a.rs",
        "fn each(_: impl Fn()) {}\nfn target() {}\nfn outer() { each(|| { fn inner() { target(); } inner(); }); }\n",
    )]));
    let outer = published.callees("outer");
    assert_eq!(listed(&outer), ["each", "inner"]);
    assert_eq!(outer.left_out, 0);
    assert_eq!(listed(&published.callees("inner")), ["target"]);
}

/// A closure's own callees hold the calls of the closures in it, at any depth.
#[test]
fn a_closures_callees_hold_those_of_the_closures_in_it() {
    let published = publish(&Spec::new(&[(
        "a.rs",
        "fn each(_: impl Fn()) {}\nfn deep() {}\nfn outer() { each(|| each(|| each(|| deep()))); }\n",
    )]));
    for (closure, calls) in [
        ("anonymous#0", &["each", "each", "deep"][..]),
        ("anonymous#1", &["each", "deep"]),
        ("anonymous#2", &["deep"]),
    ] {
        let callees = published.callees(closure);
        assert_eq!(listed(&callees), calls, "{closure}");
        assert_eq!(callees.left_out, 0, "{closure}");
    }
}

async fn checkout(spec: &Spec) -> Checkout {
    checkout_and(spec, |_| ()).await.0
}

/// The checkout, and what `read` takes from its published records.
async fn checkout_and<T>(
    spec: &Spec,
    read: impl FnOnce(&trellis::native_records::Artifact) -> T,
) -> (Checkout, T) {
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
    let taken = read(publisher.native());
    drop(publisher);
    let topology =
        TopologyRoots::isolated_for_tests(temp.path().join("cache"), temp.path().join("data"));
    (Checkout::published(temp, identity, topology).await, taken)
}

/// One aspect of a symbol: the whole answer, and that aspect's section.
fn explore(
    session: &mut Session,
    target: &str,
    aspect: &str,
    detail: &str,
    more: Value,
) -> (Value, Value) {
    let mut arguments = json!({"schemaVersion":1,"target":target,"kind":"symbol",
        "aspects":[aspect],"detail":detail});
    for (field, value) in more.as_object().unwrap() {
        arguments[field] = value.clone();
    }
    let answer = session.explore(arguments);
    assert!(answer.get("error").is_none(), "{answer}");
    let schema = |schemas| advertised(schemas)[0]["outputSchema"].clone();
    validate_structured_content(
        &[json!({"name":"trellis_explore","structuredContent":answer,
        "fullSchema":schema(OutputSchemas::Full),
        "advertisedSchema":schema(OutputSchemas::Envelope)})],
    );
    let section = crate::explore_catalog::section(&answer, aspect).clone();
    (answer, section)
}

/// Each row's callee and whether the call is in a closure.
fn marks(section: &Value) -> Vec<(Value, Value)> {
    section["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            let call = &row["row"];
            (call["calleeText"].clone(), call["inClosure"].clone())
        })
        .collect()
}

/// The calls of `middle` include its closure's, marked, and `target`'s caller is `middle`, not
/// the closure; each answer is complete.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closures_give_their_calls_to_the_function_that_contains_them() {
    let mut spec = rust();
    spec.files = vec![("src/a.rs".into(), RUST.into())];
    let (checkout, closure) = checkout_and(&spec, |native| syntax_id(native, "anonymous#0")).await;
    let mut session = checkout.session();
    for detail in ["compact", "full"] {
        let (answer, callees) = explore(
            &mut session,
            "src/a.rs::middle",
            "callees",
            detail,
            json!({}),
        );
        assert_eq!(
            marks(&callees),
            [(json!("each"), Value::Null), (json!("target"), json!(true))],
            "{answer}"
        );
        let completeness = crate::explore_catalog::completeness(&callees);
        assert_eq!(completeness["status"], "complete", "{completeness}");
        assert_eq!(completeness["boundSites"], 2, "{completeness}");
        // A nested function passed by name is not a closure: the answer states the limit.
        assert_eq!(completeness["limits"][0], "functionValues");

        let (answer, callers) = explore(
            &mut session,
            "src/a.rs::target",
            "callers",
            detail,
            json!({}),
        );
        let rows = crate::explore_catalog::expanded_rows(&callers);
        assert_eq!(rows.len(), 1, "{answer}");
        let caller = if detail == "full" {
            ("callerDisplayKey", "src/a.rs#middle.anonymousFunction@59")
        } else {
            ("callerLookupKey", "src/a.rs::middle")
        };
        assert_eq!(rows[0]["row"][caller.0], caller.1, "{answer}");
        assert_eq!(rows[0]["row"]["inClosure"], true, "{answer}");
        assert_eq!(
            crate::explore_catalog::completeness(&callers)["status"],
            "complete",
            "{answer}"
        );

        // The callers of the closure itself: no call names it, so the list proves nothing.
        let (answer, callers) = explore(&mut session, &closure, "callers", detail, json!({}));
        assert_eq!(callers["rows"], json!([]), "{answer}");
        let completeness = crate::explore_catalog::completeness(&callers);
        assert_eq!(completeness["status"], "partial", "{answer}");
        if detail == "compact" {
            // #1852: a code says it.
            let codes = crate::explore_catalog::codes(&answer);
            assert!(codes.contains(&"closureTarget"), "{answer}");
        } else {
            assert_eq!(completeness["truncated"], true, "{answer}");
        }
        // With no file to search, nothing is cut: the answer says only that.
        let nowhere = json!({"paths":["nowhere/**"]});
        let (answer, callers) = explore(&mut session, &closure, "callers", detail, nowhere);
        let completeness = crate::explore_catalog::completeness(&callers);
        assert_eq!(completeness["status"], "partial", "{answer}");
        assert_ne!(completeness["truncated"], true, "{answer}");
        let codes = crate::explore_catalog::codes(&answer);
        assert!(codes.contains(&"noFileSelected"), "{answer}");
        assert!(!codes.contains(&"closureTarget"), "{answer}");
    }
}

/// `callees` says that it leaves out the calls of a `static`'s closure, and is not `complete`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn callees_that_leave_out_closure_calls_are_never_complete() {
    let checkout = checkout(&Spec::new(&[(
        "src/a.rs",
        "fn target() {}\nstatic RUN: fn() = || target();\n",
    )]))
    .await;
    let mut session = checkout.session();
    for detail in ["compact", "full"] {
        let (answer, callees) =
            explore(&mut session, "src/a.rs::RUN", "callees", detail, json!({}));
        assert_eq!(callees["rows"], json!([]), "{answer}");
        assert_eq!(answer["partial"], true, "{answer}");
        let completeness = crate::explore_catalog::completeness(&callees);
        assert_eq!(completeness["status"], "partial", "{answer}");
        if detail == "compact" {
            // #1852: a code counts them, and full detail has the note.
            let left_out = json!({"code":"closureCallsLeftOut","count":1});
            let warnings = answer["warnings"].as_array().unwrap();
            assert!(warnings.contains(&left_out), "{answer}");
        } else {
            assert_eq!(completeness["truncated"], true, "{answer}");
            assert_eq!(
                completeness["note"],
                "1 call in closures that no named function links to their declaration is left out.",
                "{answer}"
            );
        }
    }
}

/// A failed semantic refresh of a document leaves its calls unproven, and says nothing of a
/// function in it that has none.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_semantic_tuple_leaves_a_function_without_calls_complete() {
    let path = "src/a.rs";
    let mut spec = Spec::new(&[(path, "fn calls() { target(); }\nfn target() {}\n")]);
    spec.states.insert(path.into(), s::CoverageState::Failed);
    let checkout = checkout(&spec).await;
    let mut session = checkout.session();
    for (target, status) in [("calls", "partial"), ("target", "complete")] {
        let (answer, callees) = explore(
            &mut session,
            &format!("{path}::{target}"),
            "callees",
            "full",
            json!({}),
        );
        let completeness = crate::explore_catalog::completeness(&callees);
        assert_eq!(completeness["status"], status, "{answer}");
    }
}

/// A file module's callees leave out the calls of its code's closures.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_modules_callees_are_partial_with_a_closure() {
    let mut spec = Spec::new(&[(
        "src/a.js",
        "function target() {}\nfunction each(f) {}\neach(() => target());\n",
    )]);
    spec.languages = vec![s::Language::Javascript];
    let (checkout, module) = checkout_and(&spec, module_id).await;
    let mut session = checkout.session();
    // #1852: a compact answer has a code for it, beside the module's own unproven call.
    let short = crate::explore_short::compare(
        &mut session,
        json!({"schemaVersion":1,"target":module,"kind":"symbol","aspects":["callees"]}),
        &mut std::collections::BTreeSet::new(),
    );
    for code in ["unprovenSites", "closureCallsLeftOut"] {
        let warning = json!({"code":code,"count":1});
        let warnings = short["warnings"].as_array().unwrap();
        assert!(warnings.contains(&warning), "{warning}: {short}");
    }
    let (answer, callees) = explore(&mut session, &module, "callees", "full", json!({}));
    assert_eq!(callees["rows"].as_array().unwrap().len(), 1, "{answer}");
    let completeness = crate::explore_catalog::completeness(&callees);
    assert_eq!(completeness["status"], "partial", "{completeness}");
    assert_eq!(completeness["truncated"], true, "{completeness}");
    let note = completeness["note"].as_str().unwrap();
    assert!(note.contains("1 call in closures"), "{note}");
}

/// A closure without a measured call adds no row, but a macro in it is still a gap: the answer
/// is not `complete`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_macro_in_a_left_out_closure_keeps_callees_partial() {
    let checkout = checkout(&Spec::new(&[(
        "src/a.rs",
        "macro_rules! run { ($e:expr) => { $e }; }\nfn target() {}\nstatic RUN: fn() = || run!(target());\n",
    )]))
    .await;
    let mut session = checkout.session();
    let (answer, callees) = explore(&mut session, "src/a.rs::RUN", "callees", "full", json!({}));
    let completeness = crate::explore_catalog::completeness(&callees);
    assert_eq!(completeness["status"], "partial", "{answer}");
    assert_eq!(completeness["gapDocuments"], 1, "{answer}");
    assert_eq!(completeness["truncated"], false, "{answer}");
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
    let mut session = checkout.session();
    let mut more = json!({"limit":1});
    for (offset, (text, in_closure)) in [
        ("each", Value::Null),
        ("target", json!(true)),
        ("last", Value::Null),
    ]
    .into_iter()
    .enumerate()
    {
        more["offset"] = json!(offset);
        let (answer, page) = explore(
            &mut session,
            "src/a.rs::middle",
            "callees",
            "full",
            more.clone(),
        );
        more["expectedBasis"] = answer["basis"].clone();
        assert_eq!(marks(&page), [(json!(text), in_closure)], "{answer}");
        let status = if offset == 2 { "complete" } else { "partial" };
        assert_eq!(
            crate::explore_catalog::completeness(&page)["status"],
            status,
            "{answer}"
        );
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
    let mut session = checkout.session();
    let mut callers = |detail: &str| {
        let answer = session.explore(json!({"schemaVersion":1,"kind":"symbol",
            "target":"a.js::target","aspects":["callers"],"detail":detail}));
        let section = crate::explore_catalog::section(&answer, "callers");
        let [row] = &crate::explore_catalog::rows(section, "incoming_call")[..] else {
            panic!("one caller: {answer}");
        };
        row.clone()
    };
    let compact = callers("compact");
    assert_eq!(compact["callerLookupKey"], "a.js::boot", "{compact}");
    assert_eq!(compact["inClosure"], true, "{compact}");
    let start = text.find("function () {").unwrap();
    assert_eq!(
        callers("full")["callerDisplayKey"],
        format!("a.js#boot.anonymousFunction@{start}")
    );
}
