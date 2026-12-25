#![cfg(feature = "test-support")]
//! #851: apps in `trellis_workspace_describe`, the `app` filter, and `trellis_endpoints`,
//! through the daemon-socket MCP session, each answer validated against its catalog schema.
use crate::mcp_protocol::{
    architecture_built, modern, next_reply, published_inactive_checkout, socket_session, tool,
    validate_structured_content,
};
use serde_json::{Value, json};
use std::{fs, io::Write};
use trellis::daemon::registry::CheckoutRegistry;

const SERVER: &str = "async fn health() {}\n\
async fn item() {}\n\
async fn orphan() {}\n\
fn router() -> Router {\n    Router::new()\n        .route(\"/health\", get(health))\n        \
.route(\"/items/{id}\", get(item))\n        .route(\"/orphan\", post(orphan))\n}\n\
fn main() {}\n";

/// Five `/health` calls, one template call and one call no route answers.
const WEB: &str = "import { util } from './util.js';\n\
async function load(api, id) {\n  await api(\"/health\");\n  await api(\"/health\");\n  \
await api(\"/health\");\n  await api(\"/health\");\n  await api(\"/health\");\n  \
await api(`/items/${id}`);\n  await api(\"/missing\");\n  util();\n}\n";

const ADMIN: &str = "import { view } from './view.js';\n\
async function poll(api) {\n  await api(\"/health\");\n  view();\n}\n";

/// A Rust server app, a web app and an admin app, each with its own manifest.
fn files() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            "Cargo.toml",
            "[package]\nname = \"srv\"\nversion = \"0.1.0\"\n",
        ),
        ("src/main.rs", SERVER),
        ("web/package.json", "{\"name\":\"web\"}\n"),
        ("web/app.js", WEB),
        ("web/util.js", "export function util() {}\n"),
        ("admin/package.json", "{\"name\":\"admin\"}\n"),
        ("admin/panel.js", ADMIN),
        ("admin/view.js", "export function view() {}\n"),
    ]
}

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

/// The rules file of the rules-check and authored-app tests: `[apps.console]` takes the admin
/// directory from its manifest, and the server and web files each have their app's layer.
const RULES: &str = "version = 1\n\
[apps.console]\nroots = [\"admin\"]\n\
[layers.server]\napp = \"srv\"\norder = 1\npaths = [\"src/**\"]\n\
[layers.web]\napp = \"web\"\norder = 1\npaths = [\"web/**\"]\n";

fn names(apps: &Value) -> Vec<(String, String)> {
    apps["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|app| {
            (
                app["name"].as_str().unwrap().to_owned(),
                app["source"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

/// Describe lists the effective inventory: every detected manifest without a rules file, and
/// an authored app, first and shadowing the manifest under its root, with one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn describe_lists_detected_and_authored_apps() {
    let checkout = Checkout::publish(&files(), None, 8511).await;
    let mut session = checkout.session();
    let described = session.ask(
        "trellis_workspace_describe",
        json!({"schemaVersion":1}),
        None,
    );
    let apps = &described["data"]["apps"];
    assert_eq!(apps["state"], "ready", "{apps}");
    assert_eq!(
        names(apps),
        [
            ("srv".to_owned(), "manifest".to_owned()),
            ("admin".to_owned(), "manifest".to_owned()),
            ("web".to_owned(), "manifest".to_owned()),
        ]
    );
    let srv = &apps["items"][0];
    assert_eq!(
        (
            &srv["kind"],
            &srv["manifest"],
            &srv["roots"],
            &srv["entries"]
        ),
        (
            &json!("cargo"),
            &json!("Cargo.toml"),
            &json!(["."]),
            &json!(["srv"])
        )
    );
    assert_eq!(srv["languages"], json!(["rust"]));
    assert_eq!(srv["fileCount"], 1);
    let web = &apps["items"][2];
    assert_eq!(
        (
            &web["kind"],
            &web["roots"],
            &web["languages"],
            &web["fileCount"]
        ),
        (
            &json!("npm"),
            &json!(["web"]),
            &json!(["javascript"]),
            &json!(2)
        )
    );
    // The root Cargo app contains every file, so none is in no app.
    assert_eq!(apps["noApp"], json!({"fileCount":0}));
    session.finish();

    let checkout = Checkout::publish(&files(), Some(RULES), 8512).await;
    let mut session = checkout.session();
    let described = session.ask(
        "trellis_workspace_describe",
        json!({"schemaVersion":1}),
        None,
    );
    let apps = &described["data"]["apps"];
    assert_eq!(apps["state"], "ready", "{apps}");
    assert_eq!(
        names(apps),
        [
            ("console".to_owned(), "override".to_owned()),
            ("srv".to_owned(), "manifest".to_owned()),
            ("web".to_owned(), "manifest".to_owned()),
        ]
    );
    let console = &apps["items"][0];
    assert_eq!(
        (
            &console["kind"],
            &console["manifest"],
            &console["roots"],
            &console["entries"],
            &console["fileCount"]
        ),
        (
            &json!(null),
            &json!(null),
            &json!(["admin"]),
            &json!([]),
            &json!(2)
        )
    );
    // The same inventory rules check counts.
    let check = session.ask("trellis_rules_check", json!({"schemaVersion":1}), None);
    let checked: Vec<_> = check["data"]["apps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|app| app["name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(checked, ["console", "srv", "web"]);
    session.finish();
}

/// #1569, slice 3: a proved nested Cargo workspace is one more app in describe and in the
/// rules check, with or without a rules file, and its files count under it in their implicit
/// layer. A hidden layer that selects its manifest absorbs it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn describe_and_check_list_a_nested_workspace_app() {
    let mut files = files();
    files.push((
        "drivers/probe/Cargo.toml",
        "[package]\nname = \"probe\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[workspace]\n",
    ));
    files.push((
        "drivers/probe/src/main.rs",
        "mod io;\nfn main() { io::run(); }\n",
    ));
    files.push(("drivers/probe/src/io.rs", "pub fn run() {}\n"));
    let expected = [
        ("srv".to_owned(), "manifest".to_owned()),
        ("admin".to_owned(), "manifest".to_owned()),
        ("probe".to_owned(), "manifest".to_owned()),
        ("web".to_owned(), "manifest".to_owned()),
    ];
    let checkout = Checkout::publish(&files, None, 15691).await;
    let mut session = checkout.session();
    let described = session.ask(
        "trellis_workspace_describe",
        json!({"schemaVersion":1}),
        None,
    );
    let apps = &described["data"]["apps"];
    assert_eq!(names(apps), expected, "{apps}");
    let probe = &apps["items"][2];
    assert_eq!(
        (
            &probe["kind"],
            &probe["manifest"],
            &probe["roots"],
            &probe["entries"],
            &probe["fileCount"]
        ),
        (
            &json!("cargo"),
            &json!("drivers/probe/Cargo.toml"),
            &json!(["drivers/probe"]),
            &json!(["probe"]),
            &json!(2)
        )
    );
    session.finish();

    // A root pattern that matches into the nested root assigns nothing there.
    let rules =
        format!("{RULES}[layers.tools]\napp = \"srv\"\norder = 2\npaths = [\"drivers/**\"]\n");
    let checkout = Checkout::publish(&files, Some(&rules), 15692).await;
    let mut session = checkout.session();
    let described = session.ask(
        "trellis_workspace_describe",
        json!({"schemaVersion":1}),
        None,
    );
    assert_eq!(
        names(&described["data"]["apps"]),
        [
            ("console".to_owned(), "override".to_owned()),
            ("srv".to_owned(), "manifest".to_owned()),
            ("probe".to_owned(), "manifest".to_owned()),
            ("web".to_owned(), "manifest".to_owned()),
        ]
    );
    let check = session.ask("trellis_rules_check", json!({"schemaVersion":1}), None);
    let probe = check["data"]["apps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|app| app["name"] == "probe")
        .cloned()
        .unwrap();
    assert_eq!(probe["manifest"], "drivers/probe/Cargo.toml");
    assert_eq!(probe["counts"]["conforms"], 1, "{check}");
    session.finish();

    let hidden = format!(
        "{RULES}[layers.tooling]\napp = \"srv\"\norder = 0\ndisplay = \"hidden\"\npaths = [\"drivers/**\"]\n"
    );
    let checkout = Checkout::publish(&files, Some(&hidden), 15693).await;
    let mut session = checkout.session();
    let described = session.ask(
        "trellis_workspace_describe",
        json!({"schemaVersion":1}),
        None,
    );
    let absorbed: Vec<_> = names(&described["data"]["apps"])
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert_eq!(absorbed, ["console", "srv", "web"]);
    session.finish();
}

/// #1569, slice 4: a nested app's own rules file. The check names its layers
/// `<root>:<name>` and counts them under the nested app, `rules for` answers a nested path
/// with its scope, and editing only the nested file at the same code pin changes the rules
/// hash and the verdicts. An invalid nested file fails the check, located in that file.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_nested_rules_file_governs_its_app() {
    let mut files = files();
    files.push((
        "drivers/probe/Cargo.toml",
        "[package]\nname = \"probe\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[workspace]\n",
    ));
    files.push((
        "drivers/probe/src/main.rs",
        "mod io;\nfn main() { io::run(); }\n",
    ));
    files.push(("drivers/probe/src/io.rs", "pub fn run() {}\n"));
    let nested = |entry: u32, io: u32| {
        format!(
            "version = 1\n[layers.entry]\norder = {entry}\npaths = [\"src/main.rs\"]\n\
             [layers.io]\norder = {io}\npaths = [\"src/io.rs\"]\n"
        )
    };
    let checkout = Checkout::publish(&files, Some(RULES), 15694).await;
    let dir = checkout.identity.root.join("drivers/probe/.trellis");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("rules.toml"), nested(1, 2)).unwrap();
    let mut session = checkout.session();
    let probe = |check: &Value| {
        check["data"]["apps"]
            .as_array()
            .unwrap()
            .iter()
            .find(|app| app["name"] == "probe")
            .cloned()
            .unwrap()
    };
    let check = session.ask("trellis_rules_check", json!({"schemaVersion":1}), None);
    let pair = check["data"]["instances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["target"]["path"] == "drivers/probe/src/main.rs")
        .cloned()
        .unwrap();
    assert_eq!(
        (
            &pair["sourceLayer"],
            &pair["destinationLayer"],
            &pair["status"]
        ),
        (
            &json!("drivers/probe:entry"),
            &json!("drivers/probe:io"),
            &json!("conforms")
        )
    );
    assert_eq!(probe(&check)["counts"]["conforms"], 1, "{check}");
    let before = check["data"]["rulesFile"]["contentHash"].clone();
    let answer = session.ask(
        "trellis_rules_for",
        json!({"schemaVersion":1,"paths":["drivers/probe/src/io.rs"]}),
        None,
    );
    let path = &answer["data"]["paths"][0];
    assert_eq!(path["layer"]["name"], "drivers/probe:io");
    assert_eq!(
        (&path["scope"]["root"], &path["scope"]["rulesFile"]),
        (
            &json!("drivers/probe"),
            &json!("drivers/probe/.trellis/rules.toml")
        )
    );
    // The same code pin, an edited nested file: another rules hash, and the edit's verdict.
    fs::write(dir.join("rules.toml"), nested(2, 1)).unwrap();
    let edited = session.ask("trellis_rules_check", json!({"schemaVersion":1}), None);
    assert_eq!(
        edited["data"]["indexRevision"],
        check["data"]["indexRevision"]
    );
    assert_ne!(edited["data"]["rulesFile"]["contentHash"], before);
    assert_eq!(probe(&edited)["counts"]["deviates"], 1, "{edited}");
    fs::write(dir.join("rules.toml"), "version = 2\n").unwrap();
    let invalid = session.ask(
        "trellis_rules_check",
        json!({"schemaVersion":1}),
        Some("invalid_rules"),
    );
    assert_eq!(
        invalid["error"]["diagnostic"]["path"], "drivers/probe/.trellis/rules.toml",
        "{invalid}"
    );
    session.finish();
}

/// Owner ruling 2026-12-17 (#1569): with no root rules file, a nested app's own file still
/// governs it. Its deviation is reported under its app, `rules for` answers its paths in its
/// scope, and the rest of the checkout is ungoverned.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_nested_rules_file_governs_without_a_root_file() {
    let mut files = files();
    files.push((
        "drivers/probe/Cargo.toml",
        "[package]\nname = \"probe\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[workspace]\n",
    ));
    files.push((
        "drivers/probe/src/main.rs",
        "mod io;\nfn main() { io::run(); }\n",
    ));
    files.push(("drivers/probe/src/io.rs", "pub fn run() {}\n"));
    let checkout = Checkout::publish(&files, None, 15695).await;
    let dir = checkout.identity.root.join("drivers/probe/.trellis");
    fs::create_dir(&dir).unwrap();
    fs::write(
        dir.join("rules.toml"),
        "version = 1\n[layers.entry]\norder = 2\npaths = [\"src/main.rs\"]\n\
         [layers.io]\norder = 1\npaths = [\"src/io.rs\"]\n",
    )
    .unwrap();
    let mut session = checkout.session();
    let check = session.ask("trellis_rules_check", json!({"schemaVersion":1}), None);
    let rows = check["data"]["instances"].as_array().unwrap();
    assert!(
        rows.iter().all(|row| row["target"]["path"]
            .as_str()
            .unwrap()
            .starts_with("drivers/probe/")),
        "{check}"
    );
    let probe = check["data"]["apps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|app| app["name"] == "probe")
        .cloned()
        .unwrap();
    assert_eq!(probe["counts"]["deviates"], 1, "{check}");
    let answer = session.ask(
        "trellis_rules_for",
        json!({"schemaVersion":1,"paths":["drivers/probe/src/io.rs","src/main.rs"]}),
        None,
    );
    let paths = &answer["data"]["paths"];
    assert_eq!(paths[0]["layer"]["name"], "drivers/probe:io");
    assert_eq!(
        paths[0]["scope"]["rulesFile"],
        "drivers/probe/.trellis/rules.toml"
    );
    assert_eq!(
        (&paths[1]["layer"], &paths[1]["scope"]),
        (&Value::Null, &Value::Null)
    );
    session.finish();
}

/// #909: describe's `languages` leave out an app's files in authored hidden layers (here Java
/// and Python fixtures), which still count in its `fileCount`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn describe_languages_leave_out_hidden_fixture_layers() {
    let mut files = files();
    files.push((
        "tests/fixtures/java/App.java",
        "class App { void run() {} }\n",
    ));
    files.push(("tests/fixtures/python/app.py", "def run():\n    pass\n"));
    let rules = format!(
        "{RULES}[layers.fixtures]\napp = \"srv\"\ndisplay = \"hidden\"\norder = 0\n\
        paths = [\"tests/fixtures/**\"]\n"
    );
    let checkout = Checkout::publish(&files, Some(&rules), 8519).await;
    let mut session = checkout.session();
    let described = session.ask(
        "trellis_workspace_describe",
        json!({"schemaVersion":1}),
        None,
    );
    let apps = &described["data"]["apps"];
    assert_eq!(apps["state"], "ready", "{apps}");
    let srv = &apps["items"][1];
    assert_eq!(srv["name"], "srv");
    assert_eq!(
        (&srv["languages"], &srv["fileCount"]),
        (&json!(["rust"]), &json!(3))
    );
    session.finish();
}

/// The `app` filter of references, check, find, search and the call graph: each keeps what
/// the rules check assigns to that app, an app may be named by its manifest path, and an
/// unknown app is a typed `not_found` on every tool.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_app_filter_follows_the_rules_check_assignment() {
    let checkout = Checkout::publish(&files(), Some(RULES), 8513).await;
    let mut session = checkout.session();

    // References: only the app's sources are scanned.
    let sources = |envelope: &Value| -> Vec<String> {
        let mut paths: Vec<String> = envelope["data"]["production"]
            .as_array()
            .unwrap()
            .iter()
            .map(|edge| edge["source"]["path"].as_str().unwrap().to_owned())
            .collect();
        paths.sort();
        paths.dedup();
        paths
    };
    let all = session.ask("trellis_references", json!({"schemaVersion":1}), None);
    assert!(sources(&all).len() >= 2, "{all}");
    for (app, prefix) in [
        ("web", "web/"),
        ("web/package.json", "web/"),
        ("console", "admin/"),
    ] {
        let scoped = session.ask(
            "trellis_references",
            json!({"schemaVersion":1,"app":app}),
            None,
        );
        let found = sources(&scoped);
        assert!(!found.is_empty(), "{app}: {scoped}");
        assert!(
            found.iter().all(|path| path.starts_with(prefix)),
            "{app}: {found:?}"
        );
        assert_eq!(scoped["data"]["counts"]["scannedDocuments"], 2, "{app}");
    }

    // Rules check: the instances `apps[].counts` counts under the app, whole counts.
    let check = session.ask(
        "trellis_rules_check",
        json!({"schemaVersion":1,"limit":50}),
        None,
    );
    let total = check["data"]["counts"]["comparable"].as_u64().unwrap();
    let mut listed = 0;
    for app in check["data"]["apps"].as_array().unwrap() {
        let name = app["name"].as_str().unwrap();
        let filtered = session.ask(
            "trellis_rules_check",
            json!({"schemaVersion":1,"limit":50,"app":name}),
            None,
        );
        let instances = filtered["data"]["instances"].as_array().unwrap().len() as u64;
        assert_eq!(
            instances,
            app["counts"]["comparable"].as_u64().unwrap(),
            "{name}"
        );
        assert!(instances > 0, "{name}: {filtered}");
        assert_eq!(filtered["data"]["counts"], check["data"]["counts"]);
        let paged: usize = ["instances", "testOnly", "unassigned", "externalPackages"]
            .iter()
            .map(|field| filtered["data"][*field].as_array().unwrap().len())
            .sum();
        assert_eq!(filtered["data"]["page"]["total"], paged as u64);
        listed += instances;
        let unassigned: Vec<_> = filtered["data"]["unassigned"]
            .as_array()
            .unwrap()
            .iter()
            .map(|identity| identity["path"].as_str().unwrap().to_owned())
            .collect();
        if name == "console" {
            assert_eq!(unassigned, ["admin/panel.js", "admin/view.js"]);
        } else {
            assert!(unassigned.is_empty(), "{name}: {unassigned:?}");
        }
    }
    let no_app = check["data"]["noApp"]["counts"]["comparable"]
        .as_u64()
        .unwrap();
    assert_eq!(listed + no_app, total);

    // Find and search keep the declarations in the app's files.
    let find = |session: &mut Session, query: &str, app: &str| -> Vec<String> {
        session.ask(
            "trellis_find_symbols",
            json!({"schemaVersion":1,"query":query,"app":app,"compact":true}),
            None,
        )["data"]["symbols"]
            .as_array()
            .unwrap()
            .iter()
            .map(|symbol| symbol["name"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(find(&mut session, "poll", "console"), ["poll"]);
    assert!(find(&mut session, "poll", "web").is_empty());
    assert_eq!(find(&mut session, "load", "web/package.json"), ["load"]);
    let search = |session: &mut Session, app: &str| -> Vec<String> {
        session.ask(
            "trellis_search_symbols",
            json!({"schemaVersion":1,"query":"poll","app":app,"compact":true}),
            None,
        )["data"]["hits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|hit| hit["path"].as_str().unwrap_or_default().to_owned())
            .collect()
    };
    let console_hits = search(&mut session, "console");
    assert!(!console_hits.is_empty());
    assert!(
        console_hits.iter().all(|path| path.starts_with("admin/")),
        "{console_hits:?}"
    );
    assert!(
        search(&mut session, "srv")
            .iter()
            .all(|path| !path.starts_with("admin/"))
    );

    // The call graph takes the filter; its root is the caller's own choice.
    let load = session.ask(
        "trellis_find_symbols",
        json!({"schemaVersion":1,"query":"load"}),
        None,
    )["data"]["symbols"][0]["symbolId"]
        .clone();
    session.ask(
        "trellis_call_graph",
        json!({"schemaVersion":1,"symbolId":load,"app":"web"}),
        None,
    );

    // An unknown app is a typed `not_found` everywhere, with the same static message.
    for (name, arguments) in [
        (
            "trellis_references",
            json!({"schemaVersion":1,"app":"nope"}),
        ),
        (
            "trellis_rules_check",
            json!({"schemaVersion":1,"app":"nope"}),
        ),
        (
            "trellis_find_symbols",
            json!({"schemaVersion":1,"query":"load","app":"nope"}),
        ),
        (
            "trellis_search_symbols",
            json!({"schemaVersion":1,"query":"load","app":"nope"}),
        ),
        (
            "trellis_call_graph",
            json!({"schemaVersion":1,"symbolId":load,"app":"nope"}),
        ),
        ("trellis_endpoints", json!({"schemaVersion":1,"app":"nope"})),
        // A shadowed manifest names no app.
        (
            "trellis_endpoints",
            json!({"schemaVersion":1,"app":"admin/package.json"}),
        ),
    ] {
        let failed = session.ask(name, arguments, Some("not_found"));
        assert_eq!(
            failed["error"]["message"],
            "No app of this checkout has that name or manifest path; trellis_explore {target:\".\",kind:\"workspace\",aspects:[\"declaration\"]} lists them",
            "{name}"
        );
    }
    // A malformed `app` is an invalid request that names the field.
    for app in [json!(""), json!(7), json!("a".repeat(4097))] {
        let failed = session.ask(
            "trellis_references",
            json!({"schemaVersion":1,"app":app}),
            Some("invalid_request"),
        );
        assert!(
            failed["error"]["message"]
                .as_str()
                .unwrap()
                .contains("`app`")
        );
    }
    session.finish();
}

/// `trellis_endpoints` without a rules file: every route with its matched call sites, the
/// one-sided rows, paging, the single-endpoint form, the app filter and the bounds.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn endpoints_list_routes_with_their_callers_and_the_one_sided_rows() {
    let checkout = Checkout::publish(&files(), None, 8514).await;
    let mut session = checkout.session();
    let listed = session.ask("trellis_endpoints", json!({"schemaVersion":1}), None);
    let data = &listed["data"];
    assert_eq!(data["evidence"], "structural");
    assert_eq!(data["extracted"], true);
    assert_eq!(data["limitations"].as_array().unwrap().len(), 1);
    assert_eq!(
        data["page"],
        json!({"offset":0,"nextOffset":null,"total":4})
    );
    let rows: Vec<_> = data["endpoints"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            (
                row["list"].as_str().unwrap().to_owned(),
                row["method"].as_str().unwrap().to_owned(),
                row["pathTemplate"].as_str().unwrap().to_owned(),
                row["app"].as_str().unwrap().to_owned(),
                row["callSiteCount"].as_u64().unwrap(),
            )
        })
        .collect();
    let row = |list: &str, method: &str, path: &str, app: &str, sites: u64| {
        (
            list.to_owned(),
            method.to_owned(),
            path.to_owned(),
            app.to_owned(),
            sites,
        )
    };
    assert_eq!(
        rows,
        [
            row("matched", "GET", "/health", "srv", 6),
            row("matched", "GET", "/items/{id}", "srv", 1),
            row("serverOnly", "POST", "/orphan", "srv", 0),
            row("clientOnly", "GET", "/missing", "web", 1),
        ]
    );
    let health = &data["endpoints"][0];
    assert_eq!(health["handler"]["kind"], "declaration");
    assert_eq!(health["handler"]["path"], "src/main.rs");
    assert!(health["handler"]["stableLookupKey"].is_string());
    // A list row carries five of its six call sites.
    let sites = health["callSites"].as_array().unwrap();
    assert_eq!(sites.len(), 5);
    assert!(sites.iter().all(|site| site["confidence"] == "exact"));
    let site = sites
        .iter()
        .find(|site| site["path"] == "admin/panel.js")
        .unwrap();
    assert_eq!(site["app"], "admin");
    assert_eq!(site["caller"]["name"], "poll");
    assert_eq!(
        data["endpoints"][1]["callSites"][0]["confidence"],
        "template"
    );
    assert_eq!(data["endpoints"][2]["callSites"], json!([]));
    let client_only = &data["endpoints"][3];
    assert_eq!(client_only["handler"], json!(null));
    assert_eq!(client_only["callSites"][0]["confidence"], "unresolved");
    assert_eq!(client_only["callSites"][0]["caller"]["name"], "load");

    // Pages of one row continue in order.
    let mut paged = Vec::new();
    let mut offset = json!(0);
    while !offset.is_null() {
        let page = session.ask(
            "trellis_endpoints",
            json!({"schemaVersion":1,"limit":1,"offset":offset}),
            None,
        );
        assert_eq!(page["data"]["endpoints"].as_array().unwrap().len(), 1);
        paged.push(page["data"]["endpoints"][0].clone());
        offset = page["data"]["page"]["nextOffset"].clone();
    }
    assert_eq!(json!(paged), data["endpoints"]);

    // The single-endpoint form keeps every call site of the one route.
    let single = session.ask(
        "trellis_endpoints",
        json!({"schemaVersion":1,"method":"GET","pathTemplate":"/health"}),
        None,
    );
    let rows = single["data"]["endpoints"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["callSites"].as_array().unwrap().len(), 6);
    assert_eq!(rows[0]["handler"], health["handler"]);
    // A client-only call has its own single form; an endpoint nothing names answers no
    // rows, which proves nothing.
    let missing = session.ask(
        "trellis_endpoints",
        json!({"schemaVersion":1,"pathTemplate":"/missing"}),
        None,
    );
    assert_eq!(missing["data"]["endpoints"][0]["list"], "clientOnly");
    let none = session.ask(
        "trellis_endpoints",
        json!({"schemaVersion":1,"method":"DELETE","pathTemplate":"/health"}),
        None,
    );
    assert_eq!(none["data"]["endpoints"], json!([]));
    assert_eq!(none["data"]["page"]["total"], 0);

    // The app filter keeps rows with either end in the app.
    let lists = |envelope: &Value| -> Vec<String> {
        envelope["data"]["endpoints"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| {
                format!(
                    "{} {}",
                    row["list"].as_str().unwrap(),
                    row["pathTemplate"].as_str().unwrap()
                )
            })
            .collect()
    };
    let admin = session.ask(
        "trellis_endpoints",
        json!({"schemaVersion":1,"app":"admin"}),
        None,
    );
    assert_eq!(lists(&admin), ["matched /health"]);
    let web = session.ask(
        "trellis_endpoints",
        json!({"schemaVersion":1,"app":"web/package.json"}),
        None,
    );
    assert_eq!(
        lists(&web),
        [
            "matched /health",
            "matched /items/{id}",
            "clientOnly /missing"
        ]
    );
    let srv = session.ask(
        "trellis_endpoints",
        json!({"schemaVersion":1,"app":"srv"}),
        None,
    );
    assert_eq!(lists(&srv).len(), 3);

    // Bounds and closed arguments.
    session.ask(
        "trellis_endpoints",
        json!({"schemaVersion":1,"limit":51}),
        Some("range_too_large"),
    );
    session.ask(
        "trellis_endpoints",
        json!({"schemaVersion":1,"offset":5}),
        Some("range_too_large"),
    );
    for arguments in [
        json!({"schemaVersion":1,"method":"get"}),
        json!({"schemaVersion":1,"method":"TRACE"}),
        json!({"schemaVersion":1,"pathTemplate":""}),
        json!({"schemaVersion":1,"list":"matched"}),
    ] {
        session.ask("trellis_endpoints", arguments, Some("invalid_request"));
    }
    session.finish();
}

/// With fewer than two apps nothing is extracted, and the answer says so instead of
/// returning a bare empty list.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn endpoints_with_one_app_say_they_were_not_extracted() {
    let checkout = Checkout::publish(
        &[
            ("web/package.json", "{\"name\":\"web\"}\n"),
            ("web/app.js", WEB),
            ("src/lib.rs", SERVER),
        ],
        None,
        8515,
    )
    .await;
    let mut session = checkout.session();
    let answer = session.ask("trellis_endpoints", json!({"schemaVersion":1}), None);
    assert_eq!(answer["data"]["extracted"], false);
    assert_eq!(answer["data"]["endpoints"], json!([]));
    assert_eq!(
        answer["data"]["limitations"][1],
        "not extracted: fewer than two apps"
    );
    session.finish();
}

/// #851 review (Prime, PR #868): one detected app and one authored app extract interfaces;
/// once the rules file is removed, an endpoints read waits for a core built without rules
/// instead of answering the ruled core's rows beside `extracted:false`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn endpoints_after_the_rules_file_is_removed_answer_the_unruled_core() {
    let files = [
        ("web/package.json", "{\"name\":\"web\"}\n"),
        ("web/app.js", WEB),
        ("src/lib.rs", SERVER),
    ];
    let checkout = Checkout::publish(
        &files,
        Some("version = 1\n[apps.server]\nroots = [\"src\"]\n"),
        8516,
    )
    .await;
    let mut session = checkout.session();
    let ruled = session.ask("trellis_endpoints", json!({"schemaVersion":1}), None);
    assert_eq!(ruled["data"]["extracted"], true, "{ruled}");
    assert!(!ruled["data"]["endpoints"].as_array().unwrap().is_empty());
    fs::remove_file(checkout.identity.root.join(".trellis/rules.toml")).unwrap();
    let removed = session.ask("trellis_endpoints", json!({"schemaVersion":1}), None);
    assert_eq!(removed["data"]["extracted"], false, "{removed}");
    assert_eq!(removed["data"]["endpoints"], json!([]), "{removed}");
    assert_eq!(
        removed["data"]["limitations"][1],
        "not extracted: fewer than two apps"
    );
    session.finish();
}

/// #1562: the first `trellis_endpoints` calls after an index, while the owner still computes
/// the head's core. The build is held at its last step, the whole checkout's app assignment,
/// which a read used to repeat inside its own deadline once the core was published: on a
/// large checkout or a loaded host that read ran out of time, so a call during the build
/// answered `deadline_exceeded` instead of waiting for it.
///
/// A call that outlasts the build's hold answers the typed retryable `building` with its
/// retry hint. A call still waiting when the build finishes answers the endpoints inside the
/// same deadline. The owner computed the assignment once, before it published the core, and
/// no later read of that core (endpoints, describe's apps, an `app` filter, package groups)
/// projects the whole checkout again.
/// Every answer's `catchingUp` is the one `trellis status` reports.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_first_endpoints_calls_wait_for_the_owner_and_never_repeat_its_assignment() {
    let checkout = Checkout::publish(&files(), None, 15621).await;
    let runtime = checkout
        .registry
        .lock()
        .await
        .activate(&checkout.identity.root_key)
        .unwrap();
    let scheduler = runtime.browser_scheduler().unwrap();
    let status = |runtime: &trellis::daemon::registry::CheckoutRuntime| {
        runtime.cli_status().unwrap()["catchingUp"].clone()
    };
    assert_eq!(status(&runtime), false);
    let (entered, reached) = std::sync::mpsc::channel();
    let (reading, waiting) = std::sync::mpsc::channel();
    let (release, held) = std::sync::mpsc::channel::<()>();
    let held = std::sync::Mutex::new(held);
    scheduler.set_architecture_hook_for_tests(std::sync::Arc::new(move |point| match point {
        // The core is computed and not yet published: the assignment is the build's last step.
        "architecture_apps" => {
            let _ = entered.send(());
            let _ = held
                .lock()
                .unwrap()
                .recv_timeout(trellis::testing::HANG_BACKSTOP);
        }
        // A read is waiting on the owner's signal. The owner's state is locked here.
        "architecture_read_waiting" => {
            let _ = reading.send(());
        }
        _ => {}
    }));
    // A new rules file needs a new core at this revision, as a fresh index needs its first.
    fs::create_dir(checkout.identity.root.join(".trellis")).unwrap();
    fs::write(checkout.identity.root.join(".trellis/rules.toml"), RULES).unwrap();
    scheduler.architecture_hint();
    reached
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .unwrap();
    let (client, reader, thread) = socket_session(
        &checkout.identity,
        &checkout.registry,
        checkout.session,
        Some(std::time::Duration::from_secs(3)),
    );
    let mut session = Session {
        client,
        reader,
        thread: Some(thread),
        structured: Vec::new(),
        next: 0,
    };
    let builds = scheduler.architecture_builds_for_tests();

    // The build outlasts this call's wait: `building`, with the retry hint.
    let building = session.ask(
        "trellis_endpoints",
        json!({"schemaVersion":1}),
        Some("building"),
    );
    assert_eq!(building["error"]["retryable"], true, "{building}");
    assert_eq!(building["error"]["retryAfterMs"], 250, "{building}");
    assert!(building["error"]["currentBasis"].is_object(), "{building}");
    assert_eq!(building["catchingUp"], status(&runtime), "{building}");
    waiting
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .unwrap();

    // The build finishes while this call waits: it answers, inside the same deadline.
    session.next += 1;
    writeln!(
        session.client,
        "{}",
        modern(
            json!(session.next),
            "tools/call",
            json!({"name":"trellis_endpoints","arguments":{"schemaVersion":1}})
        )
    )
    .unwrap();
    waiting
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .unwrap();
    drop(release);
    let reply = next_reply(&mut session.reader);
    tool(&reply, None, true);
    let answered = reply["result"]["structuredContent"].clone();
    session
        .structured
        .push(json!({"name":"trellis_endpoints","structuredContent":answered}));
    assert_eq!(answered["data"]["extracted"], true, "{answered}");
    assert_eq!(answered["data"]["page"]["total"], 4, "{answered}");
    assert_eq!(answered["catchingUp"], status(&runtime), "{answered}");
    assert_eq!(answered["catchingUp"], false, "{answered}");

    // Reads of the published core take the owner's assignment.
    let described = session.ask(
        "trellis_workspace_describe",
        json!({"schemaVersion":1}),
        None,
    );
    assert_eq!(described["data"]["apps"]["state"], "ready", "{described}");
    assert_eq!(described["catchingUp"], status(&runtime), "{described}");
    let scoped = session.ask(
        "trellis_endpoints",
        json!({"schemaVersion":1,"app":"web"}),
        None,
    );
    assert!(scoped["data"]["page"]["total"].as_u64().unwrap() > 0);
    session.ask(
        "trellis_find_symbols",
        json!({"schemaVersion":1,"query":"load","app":"web"}),
        None,
    );
    // Package groups, with a prefix and with an `app` filter, use the same assignment.
    for arguments in [
        json!({"schemaVersion":1,"groupBy":"package","prefix":"web"}),
        json!({"schemaVersion":1,"groupBy":"package","app":"web"}),
    ] {
        let grouped = session.ask("trellis_references", arguments, None);
        assert!(grouped["data"]["groups"].is_array(), "{grouped}");
    }
    assert_eq!(scheduler.architecture_builds_for_tests(), builds);
    let pin = scheduler
        .architecture_build_paths_for_tests()
        .last()
        .unwrap()
        .0;
    // The whole checkout was projected once from this core, by the owner. None of the reads
    // above projected it again, by the assignment or by any other path.
    let core = scheduler.architecture_core_for_tests(pin).unwrap();
    assert_eq!(core.whole_projections(), 1);
    session.finish();
}
