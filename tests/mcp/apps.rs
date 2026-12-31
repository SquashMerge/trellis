#![cfg(feature = "test-support")]
//! #851: the app inventory of the workspace target, the `app` filter, and the endpoint rows,
//! through Explore and search, and through the whole architecture answer their sections page.
use crate::explore_catalog::{Checkout, Session, rows, section, success};
use serde_json::{Value, json};
use std::fs;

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

const RULES: &str = "version = 1\n\
[apps.console]\nroots = [\"admin\"]\n\
[layers.server]\napp = \"srv\"\norder = 1\npaths = [\"src/**\"]\n\
[layers.web]\napp = \"web\"\norder = 1\npaths = [\"web/**\"]\n";

/// A nested Cargo workspace, which is an app of its own (#1569).
const PROBE: [(&str, &str); 3] = [
    (
        "drivers/probe/Cargo.toml",
        "[package]\nname = \"probe\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[workspace]\n",
    ),
    (
        "drivers/probe/src/main.rs",
        "mod io;\nfn main() { io::run(); }\n",
    ),
    ("drivers/probe/src/io.rs", "pub fn run() {}\n"),
];

/// A Rust server app, a web app and an admin app, each with its own manifest.
const FILES: [(&str, &str); 8] = [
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
];

async fn checkout(more: &[(&str, &str)], rules: Option<&str>) -> Checkout {
    let mut files = FILES.to_vec();
    files.extend_from_slice(more);
    if let Some(rules) = rules {
        files.push((".trellis/rules.toml", rules));
    }
    Checkout::with_files(&files).await
}

/// The workspace target's `declaration` section, which lists the app inventory.
fn workspace(session: &mut Session) -> Value {
    let answer = session.explore(json!({"schemaVersion":1,"target":".","kind":"workspace",
        "aspects":["declaration"],"detail":"full","limit":50}));
    success(&answer);
    let declaration = section(&answer, "declaration").clone();
    assert_eq!(
        declaration["meta"]["workspace"]["apps"]["state"], "ready",
        "{answer}"
    );
    declaration
}

/// The apps in inventory order; the workspace lists the largest first (#1941).
fn apps(session: &mut Session) -> Vec<Value> {
    let mut rows = rows(&workspace(session), "app");
    rows.sort_by_key(|row| row["identity"]["ordinal"].as_u64());
    rows.into_iter().map(|row| row["app"].clone()).collect()
}

fn names(apps: &[Value]) -> Vec<(&str, &str)> {
    apps.iter()
        .map(|app| {
            (
                app["name"].as_str().unwrap(),
                app["source"].as_str().unwrap(),
            )
        })
        .collect()
}

/// The `fields` of `value`, as one object.
fn pick(value: &Value, fields: &[&str]) -> Value {
    fields
        .iter()
        .map(|field| ((*field).to_owned(), value[*field].clone()))
        .collect::<serde_json::Map<_, _>>()
        .into()
}

/// The workspace lists the effective inventory: every detected manifest without a rules file,
/// and an authored app, first and shadowing the manifest under its root, with one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_workspace_lists_detected_and_authored_apps() {
    let fields = ["kind", "manifest", "roots", "languages", "fileCount"];
    let unruled = checkout(&[], None).await;
    let declaration = workspace(&mut unruled.session());
    let listed: Vec<Value> = rows(&declaration, "app")
        .into_iter()
        .map(|row| row["app"].clone())
        .collect();
    assert_eq!(
        names(&listed),
        [
            ("admin", "manifest"),
            ("web", "manifest"),
            ("srv", "manifest")
        ]
    );
    assert_eq!(
        pick(&listed[2], &fields),
        json!({"kind":"cargo","manifest":"Cargo.toml","roots":["."],
            "languages":["rust"],"fileCount":1})
    );
    assert_eq!(listed[2]["entries"], json!(["srv"]));
    assert_eq!(
        pick(&listed[1], &fields),
        json!({"kind":"npm","manifest":"web/package.json","roots":["web"],
            "languages":["javascript"],"fileCount":2})
    );
    // The root Cargo app contains every file, so none is in no app.
    let no_app = rows(&declaration, "no_app");
    assert_eq!(no_app.len(), 1, "{declaration}");
    assert_eq!(no_app[0]["fileCount"], 0, "{declaration}");

    let ruled = checkout(&[], Some(RULES)).await;
    let listed = apps(&mut ruled.session());
    assert_eq!(
        names(&listed),
        [
            ("console", "override"),
            ("srv", "manifest"),
            ("web", "manifest")
        ]
    );
    let console = &listed[0];
    assert_eq!(console["roots"], json!(["admin"]));
    assert_eq!(console["fileCount"], 2);
    for field in ["kind", "manifest"] {
        assert!(console[field].is_null(), "{console}");
    }
    // The same inventory the rules check counts.
    let check = ruled.whole("check", json!({})).await;
    let checked: Vec<_> = check["apps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|app| app["name"].as_str().unwrap())
        .collect();
    assert_eq!(checked, ["console", "srv", "web"]);
}

/// #1569, slice 3: a proved nested Cargo workspace is one more app in the inventory and in
/// the rules check, with or without a rules file, and its files count under it in their
/// implicit layer. A hidden layer that selects its manifest absorbs it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_workspace_lists_a_nested_workspace_app() {
    let unruled = checkout(&PROBE, None).await;
    let listed = apps(&mut unruled.session());
    assert_eq!(
        names(&listed),
        [
            ("srv", "manifest"),
            ("admin", "manifest"),
            ("probe", "manifest"),
            ("web", "manifest")
        ]
    );
    assert_eq!(
        pick(
            &listed[2],
            &["kind", "manifest", "roots", "entries", "fileCount"]
        ),
        json!({"kind":"cargo","manifest":"drivers/probe/Cargo.toml","roots":["drivers/probe"],
            "entries":["probe"],"fileCount":2})
    );

    // A root pattern that matches into the nested root assigns nothing there.
    let rules =
        format!("{RULES}[layers.tools]\napp = \"srv\"\norder = 2\npaths = [\"drivers/**\"]\n");
    let ruled = checkout(&PROBE, Some(&rules)).await;
    let listed = apps(&mut ruled.session());
    assert_eq!(
        names(&listed),
        [
            ("console", "override"),
            ("srv", "manifest"),
            ("probe", "manifest"),
            ("web", "manifest")
        ]
    );
    let check = ruled.whole("check", json!({})).await;
    let probe = checked_app(&check, "probe");
    assert_eq!(probe["manifest"], "drivers/probe/Cargo.toml");
    assert_eq!(probe["counts"]["conforms"], 1, "{check}");

    let hidden = format!(
        "{RULES}[layers.tooling]\napp = \"srv\"\norder = 0\ndisplay = \"hidden\"\npaths = [\"drivers/**\"]\n"
    );
    let absorbed = checkout(&PROBE, Some(&hidden)).await;
    let listed = apps(&mut absorbed.session());
    assert_eq!(
        names(&listed),
        [
            ("console", "override"),
            ("srv", "manifest"),
            ("web", "manifest")
        ]
    );
}

fn checked_app<'a>(check: &'a Value, name: &str) -> &'a Value {
    check["apps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|app| app["name"] == name)
        .unwrap_or_else(|| panic!("no app {name}: {check}"))
}

/// #1569, slice 4: a nested app's own rules file governs it. Editing only the nested file at
/// the same code pin changes the verdicts, and an invalid nested file fails a rules read,
/// located in that file.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_nested_rules_file_governs_its_app() {
    let nested = |entry: u32, io: u32| {
        format!(
            "version = 1\n[layers.entry]\norder = {entry}\npaths = [\"src/main.rs\"]\n\
             [layers.io]\norder = {io}\npaths = [\"src/io.rs\"]\n"
        )
    };
    let first = nested(1, 2);
    let mut files = PROBE.to_vec();
    files.push(("drivers/probe/.trellis/rules.toml", &first));
    // Owner ruling 2026-12-17: the nested file governs its app without a root file too.
    for root in [Some(RULES), None] {
        let checkout = checkout(&files, root).await;
        let check = checkout.whole("check", json!({})).await;
        let pair = check["instances"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["target"]["path"] == "drivers/probe/src/main.rs")
            .unwrap_or_else(|| panic!("{check}"));
        assert_eq!(
            pick(pair, &["sourceLayer", "destinationLayer", "status"]),
            json!({"sourceLayer":"drivers/probe:entry","destinationLayer":"drivers/probe:io",
                "status":"conforms"})
        );
        assert_eq!(checked_app(&check, "probe")["counts"]["conforms"], 1);

        // The same code pin, an edited nested file: another rules hash, and its verdict.
        let path = checkout
            .identity
            .root
            .join("drivers/probe/.trellis/rules.toml");
        fs::write(&path, nested(2, 1)).unwrap();
        let edited = checkout.whole("check", json!({})).await;
        assert_eq!(edited["indexRevision"], check["indexRevision"]);
        assert_ne!(
            edited["rulesFile"]["contentHash"],
            check["rulesFile"]["contentHash"]
        );
        assert_eq!(
            checked_app(&edited, "probe")["counts"]["deviates"],
            1,
            "{edited}"
        );

        fs::write(&path, "version = 2\n").unwrap();
        let invalid = checkout.session().explore(json!({"schemaVersion":1,
            "target":"drivers/probe/src/io.rs","kind":"file","aspects":["rules"]}));
        assert_eq!(invalid["error"]["code"], "invalid_rules", "{invalid}");
        assert_eq!(
            invalid["error"]["diagnostic"]["path"], "drivers/probe/.trellis/rules.toml",
            "{invalid}"
        );
    }
}

/// #909: an app's `languages` leave out its files in authored hidden layers (here Java and
/// Python fixtures), which still count in its `fileCount`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_apps_languages_leave_out_hidden_fixture_layers() {
    let rules = format!(
        "{RULES}[layers.fixtures]\napp = \"srv\"\ndisplay = \"hidden\"\norder = 0\n\
        paths = [\"tests/fixtures/**\"]\n"
    );
    let checkout = checkout(
        &[
            (
                "tests/fixtures/java/App.java",
                "class App { void run() {} }\n",
            ),
            ("tests/fixtures/python/app.py", "def run():\n    pass\n"),
        ],
        Some(&rules),
    )
    .await;
    let listed = apps(&mut checkout.session());
    assert_eq!(
        pick(&listed[1], &["name", "languages", "fileCount"]),
        json!({"name":"srv","languages":["rust"],"fileCount":3})
    );
}

/// The `app` filter keeps what the rules check assigns to that app, an app may be named by
/// its manifest path, and an unknown app is a typed `not_found`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_app_filter_follows_the_rules_check_assignment() {
    let checkout = checkout(&[], Some(RULES)).await;
    // References: only the app's sources are scanned.
    for (app, prefix) in [
        ("web", "web/"),
        ("web/package.json", "web/"),
        ("console", "admin/"),
    ] {
        let scoped = checkout.whole("references", json!({"app":app})).await;
        let edges = scoped["production"].as_array().unwrap();
        assert!(!edges.is_empty(), "{app}: {scoped}");
        for edge in edges {
            assert!(
                edge["source"]["path"].as_str().unwrap().starts_with(prefix),
                "{app}: {edge}"
            );
        }
        assert_eq!(scoped["counts"]["scannedDocuments"], 2, "{app}");
    }

    // Rules check: the instances `apps[].counts` counts under the app, whole counts.
    let check = checkout.whole("check", json!({})).await;
    let mut listed = 0;
    for app in check["apps"].as_array().unwrap() {
        let name = app["name"].as_str().unwrap();
        let filtered = checkout.whole("check", json!({"app":name})).await;
        let instances = filtered["instances"].as_array().unwrap().len() as u64;
        assert_eq!(
            instances,
            app["counts"]["comparable"].as_u64().unwrap(),
            "{name}"
        );
        assert!(instances > 0, "{name}: {filtered}");
        assert_eq!(filtered["counts"], check["counts"]);
        listed += instances;
        let unassigned: Vec<_> = filtered["unassigned"]
            .as_array()
            .unwrap()
            .iter()
            .map(|identity| identity["path"].as_str().unwrap())
            .collect();
        if name == "console" {
            assert_eq!(unassigned, ["admin/panel.js", "admin/view.js"]);
        } else {
            assert!(unassigned.is_empty(), "{name}: {unassigned:?}");
        }
    }
    let no_app = check["noApp"]["counts"]["comparable"].as_u64().unwrap();
    assert_eq!(
        listed + no_app,
        check["counts"]["comparable"].as_u64().unwrap()
    );

    // Search keeps the declarations in the app's files, whichever way it matches.
    let mut session = checkout.session();
    let mut search = |query: &str, matching: &str, app: &str| -> Vec<String> {
        let answer = session.ask(
            "trellis_search",
            json!({"schemaVersion":1,"query":query,"match":matching,"app":app}),
        );
        answer["data"]["hits"]
            .as_array()
            .unwrap_or_else(|| panic!("{answer}"))
            .iter()
            .map(|hit| {
                let hit = crate::mcp_protocol::spelled_hit(hit);
                hit["path"].as_str().unwrap().to_owned()
            })
            .collect()
    };
    assert_eq!(search("poll", "name", "console"), ["admin/panel.js"]);
    assert!(search("poll", "name", "web").is_empty());
    assert_eq!(search("load", "name", "web/package.json"), ["web/app.js"]);
    let meaning = search("poll", "meaning", "console");
    assert!(!meaning.is_empty());
    assert!(
        meaning.iter().all(|path| path.starts_with("admin/")),
        "{meaning:?}"
    );
    assert!(
        search("poll", "meaning", "srv")
            .iter()
            .all(|path| !path.starts_with("admin/"))
    );

    // An unknown app is a typed `not_found`, and so is a manifest an authored app shadows.
    for app in ["nope", "admin/package.json"] {
        let failed = session.ask(
            "trellis_search",
            json!({"schemaVersion":1,"query":"load","match":"name","app":app}),
        );
        assert_eq!(failed["error"]["code"], "not_found", "{failed}");
        assert!(
            failed["error"]["message"]
                .as_str()
                .unwrap()
                .starts_with("No app of this checkout has that name or manifest path"),
            "{failed}"
        );
        for kind in ["references", "check", "endpoints"] {
            let error = checkout
                .runtime()
                .await
                .architecture_answer_for_tests(kind, json!({"app":app}))
                .unwrap_err();
            assert!(
                format!("{error:#}").contains("not_found"),
                "{kind} {app}: {error:#}"
            );
        }
    }
}

/// The `endpoints` section of `target`, one page of `limit` rows from `offset`.
fn endpoints(session: &mut Session, target: &str, kind: &str, page: (u64, u64)) -> Value {
    let answer = session.explore(json!({"schemaVersion":1,"target":target,"kind":kind,
        "aspects":["endpoints"],"detail":"full","offset":page.0,"limit":page.1}));
    success(&answer);
    section(&answer, "endpoints").clone()
}

fn listed(section: &Value) -> Vec<String> {
    rows(section, "endpoint")
        .iter()
        .map(|row| {
            format!(
                "{} {} {} {} {}",
                row["list"].as_str().unwrap(),
                row["method"].as_str().unwrap(),
                row["pathTemplate"].as_str().unwrap(),
                row["app"].as_str().unwrap(),
                row["callSiteCount"]
            )
        })
        .collect()
}

/// Without a rules file: every route with its matched call sites, the one-sided rows, paging,
/// one endpoint, and an app's rows, which have either end in the app.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn endpoints_list_routes_with_their_callers_and_the_one_sided_rows() {
    let checkout = checkout(&[], None).await;
    let mut session = checkout.session();
    let whole = endpoints(&mut session, ".", "workspace", (0, 50));
    assert_eq!(whole["meta"]["endpoints"]["query"]["extracted"], true);
    assert_eq!(
        listed(&whole),
        [
            "matched GET /health srv 6",
            "matched GET /items/{id} srv 1",
            "serverOnly POST /orphan srv 0",
            "clientOnly GET /missing web 1",
        ]
    );
    let expected = rows(&whole, "endpoint");
    let health = &expected[0];
    assert_eq!(health["handler"]["kind"], "declaration");
    assert_eq!(health["handler"]["path"], "src/main.rs");
    assert!(health["handler"]["stableLookupKey"].is_string());
    // A row carries five of its six call sites.
    let sites = health["callSites"].as_array().unwrap();
    assert_eq!(sites.len(), 5);
    assert!(sites.iter().all(|site| site["confidence"] == "exact"));
    let site = sites
        .iter()
        .find(|site| site["path"] == "admin/panel.js")
        .unwrap();
    assert_eq!(site["app"], "admin");
    assert_eq!(site["caller"]["name"], "poll");
    assert_eq!(expected[1]["callSites"][0]["confidence"], "template");
    assert_eq!(expected[2]["callSites"], json!([]));
    assert_eq!(expected[3]["handler"], json!(null));
    assert_eq!(expected[3]["callSites"][0]["confidence"], "unresolved");
    assert_eq!(expected[3]["callSites"][0]["caller"]["name"], "load");

    // Pages of one row continue in order.
    let mut paged = Vec::new();
    for offset in 0..4 {
        let page = endpoints(&mut session, ".", "workspace", (offset, 1));
        assert_eq!(page["page"]["total"], 4, "{page}");
        paged.extend(rows(&page, "endpoint"));
    }
    assert_eq!(paged, expected);

    // One endpoint is a target of its own, and keeps every call site: the five that its row in
    // the list has, and the sixth.
    let one = |answer: &Value| {
        success(answer);
        assert_eq!(answer["data"]["resolved"]["kind"], "endpoint");
        let mut found = rows(section(answer, "endpoints"), "endpoint");
        assert_eq!(found.len(), 1, "{answer}");
        found.remove(0)
    };
    let mut single = |target: &str| {
        session.explore(json!({"schemaVersion":1,"target":target,"kind":"endpoint",
            "detail":"full","limit":50}))
    };
    let mut route = one(&single("GET /health"));
    let sites = route["callSites"].as_array_mut().unwrap();
    assert_eq!(sites.len(), 6);
    let last = sites.pop().unwrap();
    assert_eq!(
        (&last["path"], &last["caller"]["name"]),
        (&json!("web/app.js"), &json!("load"))
    );
    assert_eq!(route, *health);
    // A call that no route answers is one too. A route that nothing names isn't.
    assert_eq!(one(&single("GET /missing")), expected[3]);
    assert_eq!(single("DELETE /health")["error"]["code"], "not_found");

    assert_eq!(
        listed(&endpoints(&mut session, "admin", "app", (0, 50))),
        ["matched GET /health srv 6"]
    );
    assert_eq!(
        listed(&endpoints(&mut session, "web/package.json", "app", (0, 50))),
        [
            "matched GET /health srv 6",
            "matched GET /items/{id} srv 1",
            "clientOnly GET /missing web 1",
        ]
    );
    assert_eq!(
        listed(&endpoints(&mut session, "srv", "app", (0, 50))).len(),
        3
    );
}

/// #851 review: one detected app and one authored app extract interfaces; once the rules file
/// is removed, an endpoints read waits for a core built without rules instead of answering the
/// ruled core's rows beside `extracted:false`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn endpoints_after_the_rules_file_is_removed_answer_the_unruled_core() {
    let checkout = Checkout::with_files(&[
        ("web/package.json", "{\"name\":\"web\"}\n"),
        ("web/app.js", WEB),
        ("src/lib.rs", SERVER),
        (
            ".trellis/rules.toml",
            "version = 1\n[apps.server]\nroots = [\"src\"]\n",
        ),
    ])
    .await;
    let mut session = checkout.session();
    let ruled = endpoints(&mut session, ".", "workspace", (0, 50));
    assert_eq!(ruled["meta"]["endpoints"]["query"]["extracted"], true);
    assert!(!rows(&ruled, "endpoint").is_empty());
    // No core without rules can be published until `release` goes.
    let scheduler = checkout.runtime().await.browser_scheduler().unwrap();
    let (release, held) = std::sync::mpsc::channel::<()>();
    let held = std::sync::Mutex::new(held);
    scheduler.set_architecture_hook_for_tests(std::sync::Arc::new(move |point| {
        if point == "architecture_apps" {
            let _ = held
                .lock()
                .unwrap()
                .recv_timeout(trellis::testing::HANG_BACKSTOP);
        }
    }));
    fs::remove_file(checkout.identity.root.join(".trellis/rules.toml")).unwrap();
    // The ruled core is still published, and must not answer for the missing rules file. Two
    // checks see to that, the lookup in `explore_architecture_context` and
    // `ArchitectureContext::from_published`: this fails only when both are gone.
    let early = session.explore(json!({"schemaVersion":1,"target":".","kind":"workspace",
        "aspects":["endpoints"],"detail":"full"}));
    assert_eq!(early["error"]["code"], "building", "{early}");
    drop(release);
    checkout.built().await;
    let removed = endpoints(&mut session, ".", "workspace", (0, 50));
    let meta = &removed["meta"]["endpoints"]["query"];
    assert_eq!(meta["extracted"], false, "{removed}");
    assert!(
        removed.to_string().contains("fewer than two apps"),
        "{removed}"
    );
    assert!(rows(&removed, "endpoint").is_empty(), "{removed}");
}

/// #1562: the first endpoints calls after an index, while the owner still computes the head's
/// core. The build is held at its last step, the whole checkout's app assignment, which a read
/// used to repeat inside its own deadline once the core was published: on a large checkout or a
/// loaded host that read ran out of time, so a call during the build answered
/// `deadline_exceeded` instead of waiting for it.
///
/// A call that outlasts the build's hold answers the typed retryable `building` with its retry
/// hint. A call still waiting when the build finishes answers the endpoints inside the same
/// deadline. The owner computed the assignment once, before it published the core, and no later
/// read of that core (endpoints, the app inventory, an `app` filter, package groups) projects
/// the whole checkout again. Every answer's `catchingUp` is the one `trellis status` reports.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_first_endpoints_calls_wait_for_the_owner_and_never_repeat_its_assignment() {
    let checkout = checkout(&[], None).await;
    let runtime = checkout.runtime().await;
    let scheduler = runtime.browser_scheduler().unwrap();
    let catching_up = || runtime.cli_status().unwrap()["catchingUp"].clone();
    assert_eq!(catching_up(), false);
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
        "architecture_published_waiting" => {
            let _ = reading.send(());
        }
        _ => {}
    }));
    // A new rules file needs a new core at this revision, as a fresh index needs its first.
    fs::create_dir_all(checkout.identity.root.join(".trellis")).unwrap();
    fs::write(checkout.identity.root.join(".trellis/rules.toml"), RULES).unwrap();
    scheduler.architecture_hint();
    reached
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .unwrap();
    let mut session = checkout.session();
    let builds = scheduler.architecture_builds_for_tests();
    let call = json!({"schemaVersion":1,"target":".","kind":"workspace",
        "aspects":["endpoints"],"detail":"full"});

    // The build outlasts this call's wait: `building`, with the retry hint.
    let building = session.explore(call.clone());
    assert_eq!(building["error"]["code"], "building", "{building}");
    assert_eq!(building["error"]["retryable"], true, "{building}");
    assert_eq!(building["error"]["retryAfterMs"], 250, "{building}");
    assert!(building["error"]["currentBasis"].is_object(), "{building}");
    assert_eq!(building["catchingUp"], catching_up(), "{building}");
    waiting
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .unwrap();
    while waiting.try_recv().is_ok() {}

    // The build finishes while this call waits: it answers, inside the same deadline.
    session.send(
        "tools/call",
        json!({"name":"trellis_explore","arguments":call}),
    );
    waiting
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .unwrap();
    drop(release);
    let answered = session.reply()["result"]["structuredContent"].clone();
    success(&answered);
    let endpoints = section(&answered, "endpoints");
    assert_eq!(
        endpoints["meta"]["endpoints"]["query"]["extracted"], true,
        "{answered}"
    );
    assert_eq!(endpoints["page"]["total"], 4, "{answered}");
    assert_eq!(answered["catchingUp"], catching_up(), "{answered}");
    assert_eq!(answered["catchingUp"], false, "{answered}");

    // Reads of the published core take the owner's assignment.
    assert_eq!(apps(&mut session).len(), 3);
    for (target, kind, aspect) in [
        ("web", "app", "endpoints"),
        ("web", "app", "references"),
        ("web", "directory", "structure"),
    ] {
        let scoped = session.explore(json!({"schemaVersion":1,"target":target,"kind":kind,
            "aspects":[aspect]}));
        success(&scoped);
        assert!(
            !section(&scoped, aspect)["rows"]
                .as_array()
                .unwrap()
                .is_empty(),
            "{scoped}"
        );
    }
    let found = session.ask(
        "trellis_search",
        json!({"schemaVersion":1,"query":"load","match":"name","app":"web"}),
    );
    assert_eq!(
        found["data"]["hits"].as_array().unwrap().len(),
        1,
        "{found}"
    );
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
}
