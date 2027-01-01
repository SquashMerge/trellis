#![cfg(feature = "test-support")]
//! #1939, #2134: a call without `kind` whose target names a declaration and nothing else
//! doesn't wait for the architecture build.
use crate::explore_catalog::{Checkout, files, rows, section, success};
use crate::mcp_protocol::published_inactive_checkout;
use crate::rules_revisions::republish;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex, mpsc};

/// A layer of the npm app `chart.js`, so it is also named `chart.js::load`, as the function of
/// the file `chart.js` is; and an app named like a declaration.
const RULES: &str = "version = 1\n\
[apps.\"src/lib.rs::caller\"]\nroots = [\"tests\"]\n\
[layers.load]\napp = \"chart.js\"\norder = 1\npaths = [\"chart.js\"]\n";

/// Rules that parse, for an app the checkout doesn't have.
const UNFIT_RULES: &str =
    "version = 1\n[layers.web]\napp = \"nosuch\"\norder = 1\npaths = [\"src\"]\n";

/// Holds every following build before its core is published, until the sender is dropped.
fn hold_build(scheduler: &trellis::http::DaemonState) -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
    let (entered, reached) = mpsc::channel();
    let (release, held) = mpsc::channel::<()>();
    let held = Mutex::new(held);
    scheduler.set_architecture_hook_for_tests(Arc::new(move |point| {
        if point == "architecture_apps" {
            let _ = entered.send(());
            let _ = held
                .lock()
                .unwrap()
                .recv_timeout(trellis::testing::HANG_BACKSTOP);
        }
    }));
    (reached, release)
}

fn call(target: &str, aspects: Option<&[&str]>) -> Value {
    let mut call = json!({"schemaVersion":1,"target":target});
    if let Some(aspects) = aspects {
        call["aspects"] = json!(aspects);
    }
    call
}

/// The build is held at its last step, before the owner publishes the core. A declaration's
/// name, lookup key and syntax ID answer then, exactly as they do once the core is published.
/// What is also an app, a layer or a directory, or asks for what the core holds, waits.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_declaration_without_a_kind_answers_during_the_build() {
    let mut files = files();
    files.push((
        "src/twice.rs",
        "#[cfg(unix)]\npub fn twice() {}\n#[cfg(windows)]\npub fn twice() {}\n",
    ));
    files.push(("src/twin.rs", "pub fn twin() {}\n"));
    files.push(("package.json", "{\"name\":\"chart.js\"}\n"));
    files.push(("chart.js", "export function load() {}\n"));
    // An app named like a function, and a manifest that can't be parsed, which names none.
    files.push(("near/index.js", "export function nearby() {}\n"));
    files.push(("near/package.json", "{\"name\":\"nearby\"}\n"));
    files.push(("broken/index.js", "export function shaky() {}\n"));
    files.push(("broken/package.json", "{\"name\":\"shaky\"\n"));
    // A name npm forbids. A nested manifest is captured beside a source.
    files.push(("bad/index.js", "export function bad() {}\n"));
    files.push((
        "bad/package.json",
        "{\"name\":\"src/outside.rs::outside\"}\n",
    ));
    let temp = tempfile::tempdir().unwrap();
    let (identity, topology) = published_inactive_checkout(temp.path(), &files);
    // A directory named like a declaration's ID.
    let (_, native) = republish(temp.path(), &identity.root);
    let taken = crate::graph_fixtures::syntax_id(&native, "twin");
    std::fs::create_dir(identity.root.join(&taken)).unwrap();
    std::fs::write(
        identity.root.join(&taken).join("inside.rs"),
        "pub fn inside() {}\n",
    )
    .unwrap();
    republish(temp.path(), &identity.root);
    let checkout = Checkout::published(temp, identity, topology).await;
    let runtime = checkout.runtime().await;
    let id = crate::graph_fixtures::syntax_id(&native, "target");
    let scheduler = runtime.browser_scheduler().unwrap();
    let (reached, release) = hold_build(&scheduler);
    // Changed rules need a new core at this revision, as a fresh index needs its first.
    std::fs::write(checkout.identity.root.join(".trellis/rules.toml"), RULES).unwrap();
    scheduler.architecture_hint();
    reached
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .unwrap();
    // A call that finds the core building spends its wait at once, but not its answer reserve.
    let clock = Arc::downgrade(&runtime);
    runtime.set_mcp_building_gate_for_tests(Arc::new(move || {
        clock
            .upgrade()
            .unwrap()
            .advance_mcp_clock_for_tests(std::time::Duration::from_secs(4));
    }));
    let clock = runtime.clone();
    let mut session = checkout.hooked(trellis::mcp::TransportHooksForTests {
        paused_clock_for_tests: Some(Arc::new(move || clock.mcp_call_clock_now_for_tests())),
        ..Default::default()
    });

    let mut answered = Vec::new();
    for (target, aspects) in [
        ("src/lib.rs::target", Some(&["callers"][..])),
        (&id, Some(&["callers"])),
        ("src/lib.rs::target", None),
        (&id, None),
        (
            "src/lib.rs::target",
            Some(&["declaration", "callees", "source", "rules"]),
        ),
        // A key or name of two declarations answers its candidates.
        ("src/twice.rs::twice", None),
        ("twice", None),
        ("target", Some(&["callers"])),
        ("target", None),
        ("shaky", None),
    ] {
        let call = call(target, aspects);
        let answer = session.explore(call.clone());
        success(&answer);
        answered.push((call, answer));
    }
    for (_, answer) in answered[..2].iter().chain([&answered[7]]) {
        assert_eq!(answer["data"]["resolved"]["kind"], "symbol", "{answer}");
        assert!(
            !rows(section(answer, "callers"), "incoming_call").is_empty(),
            "{answer}"
        );
    }
    assert_eq!(answered[5].1["data"]["page"]["total"], 2);
    assert_eq!(answered[6].1["data"]["page"]["total"], 2);

    let hint = "If the target is a declaration, kind \"symbol\" avoids this wait";
    let mut waited = Vec::new();
    for (target, aspects, hinted) in [
        // Also the name of an app, and of a layer by its app's.
        ("src/lib.rs::caller", None, true),
        ("chart.js::load", None, true),
        (&taken, None, true),
        // The names of an app and of a layer, and an app's name that npm forbids.
        ("nearby", None, true),
        ("load", None, true),
        ("src/outside.rs::outside", None, true),
        // Paths, endpoints and names of nothing.
        ("nosuchname", None, true),
        ("src/lib.rs", Some(&["source"][..]), true),
        ("GET /health", None, true),
        // A key that names no declaration.
        ("src/lib.rs::absent", None, true),
        // These wait with the kind too.
        ("src/lib.rs::target", Some(&["callers", "endpoints"]), false),
        ("crate::outside::outside", None, false),
    ] {
        let call = call(target, aspects);
        let answer = session.explore(call.clone());
        assert_eq!(answer["error"]["code"], "building", "{target}: {answer}");
        let message = answer["error"]["message"].as_str().unwrap();
        assert_eq!(message.ends_with(hint), hinted, "{target}: {message}");
        waited.push(call);
    }
    // Rules that don't fit the checkout: the build reports them, so the call waits.
    let rules = checkout.identity.root.join(".trellis/rules.toml");
    std::fs::write(&rules, UNFIT_RULES).unwrap();
    for target in ["src/lib.rs::target", "target"] {
        let answer = session.explore(call(target, None));
        assert_eq!(answer["error"]["code"], "building", "{target}: {answer}");
    }
    std::fs::write(&rules, RULES).unwrap();

    drop(release);
    let owner = scheduler.clone();
    tokio::task::spawn_blocking(move || owner.await_architecture_idle_for_tests())
        .await
        .unwrap();
    for (call, held) in answered {
        let published = session.explore(call.clone());
        assert_eq!(published["data"], held["data"], "{call}");
    }
    for (call, kinds) in [
        (&waited[0], ["symbol", "app"]),
        (&waited[1], ["symbol", "layer"]),
        (&waited[2], ["symbol", "directory"]),
        (&waited[3], ["symbol", "app"]),
        (&waited[4], ["symbol", "layer"]),
        (&waited[5], ["symbol", "app"]),
    ] {
        let answer = session.explore(call.clone());
        success(&answer);
        let mut found: Vec<_> = answer["data"]["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .map(|candidate| candidate["kind"].as_str().unwrap())
            .collect();
        found.dedup();
        assert_eq!(found, kinds, "{call}");
    }

    // Rules that parse but don't fit the checkout still fail the call.
    std::fs::write(&rules, UNFIT_RULES).unwrap();
    scheduler.architecture_hint();
    let owner = scheduler.clone();
    tokio::task::spawn_blocking(move || owner.await_architecture_idle_for_tests())
        .await
        .unwrap();
    for target in ["src/lib.rs::target", "target"] {
        let answer = session.explore(call(target, None));
        assert_eq!(answer["error"]["code"], "invalid_rules", "{answer}");
        assert!(answer["error"]["diagnostic"].is_object(), "{answer}");
    }

    // Without a rules file, every manifest's app counts.
    let (reached, release) = hold_build(&scheduler);
    std::fs::remove_file(&rules).unwrap();
    scheduler.architecture_hint();
    reached
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .unwrap();
    let held = session.explore(call("target", None));
    success(&held);
    let answer = session.explore(call("nearby", None));
    assert_eq!(answer["error"]["code"], "building", "{answer}");
    drop(release);
    tokio::task::spawn_blocking(move || scheduler.await_architecture_idle_for_tests())
        .await
        .unwrap();
    let published = session.explore(call("target", None));
    assert_eq!(published["data"], held["data"]);
    let answer = session.explore(call("nearby", None));
    assert_eq!(answer["data"]["page"]["total"], 2, "{answer}");
}
