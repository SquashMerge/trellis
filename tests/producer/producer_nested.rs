//! Nested Cargo workspace roots (#1636) end to end, against the test stub standing in for
//! rust-analyzer (`TRELLIS_TEST_PRODUCER_NESTED=1`, Rust documents). The checkout has a root
//! package, a proved nested workspace root `ws/`, and two overlapping nested roots `over/` and
//! `over/inner/` that #1569 refuses. The stub's mode gives a nested root's run its own behavior
//! through `nested`, keyed by a file only that root's worktree holds (`src/lib.rs`; the root
//! package has `src/main.rs`). Automatic runs are ordered by the watcher and the run records,
//! never by sleeping.
#![cfg(feature = "test-support")]
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::{fs, path::Path, path::PathBuf};

use crate::producer_resident_delta::{
    FAST, edit, ended, head_selection, recorded_fallback, requests,
};
use crate::producer_run::{STUB, World, reply, stderr};
use crate::semantic_batch_support::{BatchFixture, DocSpec, edit_scip};
use crate::support;

const NESTED: (&str, &str) = ("TRELLIS_TEST_PRODUCER_NESTED", "1");
const RUST: (&str, &str) = ("TRELLIS_TEST_PRODUCER_STUB_LANGUAGE", "rust");

fn package(name: &str, workspace: &str) -> String {
    format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n{workspace}")
}

fn checkout(root: &Path) {
    let write = |path: &str, text: &str| {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    write("Cargo.toml", &package("root", ""));
    write("src/main.rs", "fn main() {}\n");
    write("ws/Cargo.toml", &package("ws", "[workspace]\n"));
    write("ws/src/lib.rs", "pub fn ws() {}\n");
    write(
        "over/Cargo.toml",
        &package("over", "[workspace]\nmembers = [\"inner\"]\n"),
    );
    write("over/src/lib.rs", "pub fn over() {}\n");
    write("over/inner/Cargo.toml", &package("inner", "[workspace]\n"));
    write("over/inner/src/lib.rs", "pub fn inner() {}\n");
}

/// `checkout` with a second proved root `zz/`.
fn two_roots(root: &Path) {
    checkout(root);
    fs::create_dir_all(root.join("zz/src")).unwrap();
    fs::write(root.join("zz/Cargo.toml"), package("zz", "[workspace]\n")).unwrap();
    fs::write(root.join("zz/src/lib.rs"), "pub fn zz() {}\n").unwrap();
}

fn world(extra: &[(&str, &str)], setup: impl FnOnce(&Path)) -> World {
    let mut env = vec![NESTED, RUST];
    env.extend_from_slice(extra);
    World::with_setup(&[], &env, setup)
}

/// An artifact holding `paths`, each with its own definition `symbol`, under `name` in the stub
/// directory.
fn artifact(world: &World, name: &str, docs: &[(&str, &str)]) -> PathBuf {
    let fixture = BatchFixture::from_published(&world.index_db(), &world.checkout.root).synthetic();
    let specs: Vec<DocSpec> = docs
        .iter()
        .map(|(path, symbol)| {
            DocSpec::new(path)
                .occurrence(&[0, 0, 1], &[], symbol, 1)
                .symbol(symbol, 17, &[])
        })
        .collect();
    let bytes = edit_scip(&fixture.scip_bytes("rust", &specs), |index| {
        index.metadata.as_mut().unwrap().project_root = String::new();
    });
    let path = world.stub_dir.path().join(name);
    fs::write(&path, bytes).unwrap();
    path
}

/// The root package's artifact, `variant` making its bytes differ between runs.
fn root_artifact(world: &World, variant: u32) -> PathBuf {
    artifact(
        world,
        &format!("root-{variant}.scip"),
        &[("src/main.rs", &format!("pkg main{variant}()."))],
    )
}

/// `ws/`'s artifact, in its own paths.
fn ws_artifact(world: &World, variant: u32) -> PathBuf {
    artifact(
        world,
        &format!("ws-{variant}.scip"),
        &[("src/lib.rs", &format!("pkg ws{variant}()."))],
    )
}

/// The selected coverage of every Rust document at the head, by path.
fn coverage(world: &World) -> Vec<(String, String)> {
    let db =
        Connection::open_with_flags(world.index_db(), OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let mut statement = db
        .prepare(
            "SELECT c.path,c.state FROM semantic_coverage c JOIN index_metadata m ON m.singleton=1 \
             WHERE c.revision_id='pin:v1:'||m.index_generation||':'||m.index_revision \
             AND c.language='rust' AND c.producer_id=?1 ORDER BY c.path",
        )
        .unwrap();
    statement
        .query_map([STUB], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

fn expected(states: &[(&str, &str)]) -> Vec<(String, String)> {
    states
        .iter()
        .map(|(path, state)| ((*path).to_owned(), (*state).to_owned()))
        .collect()
}

/// The manual run's reply, which must have imported.
fn imported(world: &World) -> Value {
    imported_with(world, &[])
}

/// `imported` with `extra` arguments on the run.
fn imported_with(world: &World, extra: &[&str]) -> Value {
    let output = world.run(extra);
    let run = reply(&output);
    assert_eq!(run["outcome"], "imported", "{run} {}", stderr(&output));
    run
}

fn nested_record(world: &World, run: &Value) -> Value {
    world.record(run["runId"].as_str().unwrap())["nestedRoots"].clone()
}

fn marker_lines(world: &World) -> usize {
    fs::read_to_string(&world.marker).map_or(0, |text| text.lines().count())
}

#[test]
fn a_proved_nested_root_gets_evidence_and_a_refused_one_keeps_its_reason() {
    let world = world(&[], two_roots);
    let ws = ws_artifact(&world, 0);
    world.mode(json!({
        "emit": root_artifact(&world, 0),
        "nested": {"src/lib.rs": {"emit": ws}},
    }));
    let run = imported(&world);
    assert_eq!(
        coverage(&world),
        expected(&[
            ("over/inner/src/lib.rs", "failed"),
            ("over/src/lib.rs", "failed"),
            ("src/main.rs", "complete"),
            ("ws/src/lib.rs", "complete"),
            ("zz/src/lib.rs", "complete"),
        ])
    );
    let record = nested_record(&world, &run);
    // Each proved root ran alone, one after the other.
    assert_eq!(record["roots"].as_array().unwrap().len(), 2, "{record}");
    assert_eq!(record["roots"][1]["path"], "zz", "{record}");
    assert_eq!(record["roots"][1]["outcome"], "emitted", "{record}");
    let root = &record["roots"][0];
    assert_eq!(
        (
            &root["path"],
            &root["outcome"],
            &root["via"],
            &root["documents"]
        ),
        (
            &json!("ws"),
            &json!("emitted"),
            &json!("oneShot"),
            &json!(1)
        ),
        "{record}"
    );
    assert_eq!(
        record["skipped"],
        json!([
            {"path": "over", "reason": "refused"},
            {"path": "over/inner", "reason": "refused"},
        ])
    );
    // The root package's producer and each nested root's ran once.
    assert_eq!(marker_lines(&world), 3);

    // Unchanged, the root's output comes from the cache: no nested producer runs.
    world.mode(json!({
        "emit": root_artifact(&world, 1),
        "nested": {"src/lib.rs": {"exit": 9}},
    }));
    let run = imported(&world);
    let record = nested_record(&world, &run);
    assert_eq!(record["roots"][0]["via"], "cache", "{record}");
    assert_eq!(record["roots"][1]["via"], "cache", "{record}");
    assert_eq!(marker_lines(&world), 4);
    assert_eq!(
        coverage(&world)[3],
        ("ws/src/lib.rs".into(), "complete".into())
    );
}

#[test]
fn roots_past_the_cap_keep_their_state_with_a_typed_note() {
    let world = world(&[("TRELLIS_TEST_PRODUCER_NESTED_CAP", "1")], two_roots);
    world.mode(json!({
        "emit": root_artifact(&world, 0),
        "nested": {"src/lib.rs": {"emit": ws_artifact(&world, 0)}},
    }));
    let run = imported(&world);
    let record = nested_record(&world, &run);
    assert_eq!(record["roots"].as_array().unwrap().len(), 1, "{record}");
    assert_eq!(record["roots"][0]["path"], "ws");
    assert!(
        record["skipped"]
            .as_array()
            .unwrap()
            .contains(&json!({"path": "zz", "reason": "capped"})),
        "{record}"
    );
    let states = coverage(&world);
    assert!(states.contains(&("ws/src/lib.rs".into(), "complete".into())));
    assert!(states.contains(&("zz/src/lib.rs".into(), "failed".into())));
}

#[test]
fn a_failed_nested_root_never_fails_the_root_workspace() {
    let world = world(&[], checkout);
    world.mode(json!({
        "emit": root_artifact(&world, 0),
        "nested": {"src/lib.rs": {"exit": 3}},
    }));
    let run = imported(&world);
    let record = nested_record(&world, &run);
    let root = &record["roots"][0];
    assert_eq!(root["outcome"], "failed", "{record}");
    assert!(
        root["error"]
            .as_str()
            .unwrap()
            .starts_with("producer_failed"),
        "{record}"
    );
    let states = coverage(&world);
    assert!(states.contains(&("src/main.rs".into(), "complete".into())));
    assert!(states.contains(&("ws/src/lib.rs".into(), "failed".into())));
}

/// `ws/`'s artifact with a document whose occurrence range has two values: the import refuses
/// the whole artifact.
fn malformed_ws_artifact(world: &World) -> PathBuf {
    let fixture = BatchFixture::from_published(&world.index_db(), &world.checkout.root).synthetic();
    let bad = edit_scip(
        &fixture.scip_bytes(
            "rust",
            &[DocSpec::new("src/lib.rs").occurrence(&[0, 0], &[], "pkg ws().", 1)],
        ),
        |index| index.metadata.as_mut().unwrap().project_root = String::new(),
    );
    let path = world.stub_dir.path().join("bad.scip");
    fs::write(&path, bad).unwrap();
    path
}

/// A batch carrying nested documents that is refused before it is enqueued (here while it is
/// written) is written again without them: the root still publishes.
#[test]
fn a_batch_refused_before_it_is_enqueued_is_written_again_without_nested_documents() {
    let world = world(
        &[("TRELLIS_TEST_PRODUCER_FAIL_NESTED_WRITE", "1")],
        checkout,
    );
    world.mode(json!({
        "emit": root_artifact(&world, 0),
        "nested": {"src/lib.rs": {"emit": ws_artifact(&world, 0)}},
    }));
    let run = imported(&world);
    let record = nested_record(&world, &run);
    let root = &record["roots"][0];
    assert_eq!(root["outcome"], "failed", "{record}");
    assert_eq!(root["error"], "batch_refused (producer_output_invalid)");
    let states = coverage(&world);
    assert!(states.contains(&("src/main.rs".into(), "complete".into())));
    assert!(states.contains(&("ws/src/lib.rs".into(), "failed".into())));
}

#[test]
fn a_nested_artifact_the_import_refuses_is_dropped_and_the_root_still_publishes() {
    let world = world(&[], checkout);
    let bad_path = malformed_ws_artifact(&world);
    world.mode(json!({
        "emit": root_artifact(&world, 0),
        "nested": {"src/lib.rs": {"emit": bad_path}},
    }));
    let run = imported(&world);
    let record = nested_record(&world, &run);
    let root = &record["roots"][0];
    assert_eq!(root["outcome"], "failed", "{record}");
    assert!(
        root["error"]
            .as_str()
            .unwrap()
            .starts_with("import_refused"),
        "{record}"
    );
    let states = coverage(&world);
    assert!(states.contains(&("src/main.rs".into(), "complete".into())));
    assert!(states.contains(&("ws/src/lib.rs".into(), "failed".into())));
}

// --- Incremental runs ---

/// A daemon whose stub speaks rust-analyzer's driver protocol (#1419), with nested roots on.
fn resident_world() -> World {
    resident_world_of(checkout)
}

/// `resident_world` over the checkout `setup` writes.
fn resident_world_of(setup: impl FnOnce(&Path)) -> World {
    resident_world_with(&[], setup)
}

/// `resident_world_of` with `extra` in the daemon's environment.
fn resident_world_with(extra: &[(&str, &str)], setup: impl FnOnce(&Path)) -> World {
    let (name, value) = support::auto_intervals(FAST.0, FAST.1, FAST.2);
    let driver = support::stub_path().display().to_string();
    let mut env = vec![
        NESTED,
        RUST,
        (trellis::testing::NATIVE_WATCHER_ENV, "on"),
        (name.as_str(), value.as_str()),
        ("TRELLIS_TEST_RESIDENT_DRIVER", "rust"),
        ("TRELLIS_TEST_RA_DRIVER", driver.as_str()),
    ];
    env.extend_from_slice(extra);
    World::with_setup(&[], &env, setup)
}

fn root_log(world: &World) -> PathBuf {
    crate::producer_resident_delta::log(world)
}

fn nested_log(world: &World) -> PathBuf {
    world.stub_dir.path().join("nested-driver.log")
}

fn nested_requests(world: &World) -> Vec<Value> {
    fs::read_to_string(nested_log(world))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// The stub's behavior: the root package's batch command and server emit `root`, its server
/// answers a delta with `delta`; `ws/`'s one-shot and session emit `ws`.
fn resident_mode(world: &World, root: &Path, delta: Value, ws: &Path) {
    world.mode(json!({
        "emit": root,
        "driver": {"log": root_log(world), "full": {"emit": root}, "delta": delta},
        "nested": {"src/lib.rs": {
            "emit": ws,
            "driver": {"log": nested_log(world), "full": {"emit": ws}},
        }},
    }));
}

/// Approve with one manual run, edit, opt in with a resident server, and let the first
/// automatic run (the edit's: a full emission of the root server, `ws/` from the cache) end.
fn opted_in(world: &World) {
    opted_in_with(world, &[]);
}

/// `opted_in` with `extra` arguments on the manual run.
fn opted_in_with(world: &World, extra: &[&str]) {
    let ws = ws_artifact(world, 0);
    resident_mode(world, &root_artifact(world, 0), json!({}), &ws);
    imported_with(world, extra);
    let root = artifact(world, "root-first.scip", &[("src/main.rs", "pkg first().")]);
    resident_mode(world, &root, json!({}), &ws);
    edit(
        world,
        "src/main.rs",
        "fn main() { first(); }\nfn first() {}\n",
    );
    support::enable_auto(&world.checkout.root, STUB, "resident = true");
    let records = ended(world, 1);
    assert_eq!(records[0]["outcome"], "imported", "{}", records[0]);
    assert_eq!(records[0]["resident"], "resident: full (first use)");
    assert_eq!(records[0]["nestedRoots"]["roots"][0]["via"], "cache");
}

#[test]
fn an_edit_in_a_nested_root_reemits_only_that_root_through_its_session() {
    let world = resident_world();
    opted_in(&world);
    let (base, _, _) = head_selection(&world);
    let root_requests = requests(&world).len();

    let edited = ws_artifact(&world, 1);
    resident_mode(&world, &root_artifact(&world, 9), json!({}), &edited);
    edit(
        &world,
        "ws/src/lib.rs",
        "pub fn ws() { helper(); }\nfn helper() {}\n",
    );
    let records = ended(&world, 2);
    let record = &records[1];
    assert_eq!(record["outcome"], "imported", "{record}");
    assert_eq!(record["resident"], "resident: delta (nested roots only)");
    assert_eq!(record["nestedRoots"]["rootEmitted"], false, "{record}");
    assert_eq!(
        record["nestedRoots"]["roots"][0]["via"], "session",
        "{record}"
    );
    // The root package's server was only asked whether the step touches its build inputs: a
    // delta from a revision it is not at, which it answered without applying anything.
    let root = requests(&world);
    assert_eq!(root.len(), root_requests + 1, "{root:?}");
    let probe = root.last().unwrap();
    assert_eq!(probe["op"], "delta");
    assert!(
        probe["from"].as_str().unwrap().starts_with("probe-"),
        "{probe}"
    );
    assert_eq!(probe["changed"], json!([]));
    assert_eq!(probe["others"], json!(["ws/src/lib.rs"]));
    let nested = nested_requests(&world);
    assert_eq!(nested.len(), 1, "{nested:?}");
    assert_eq!(nested[0]["op"], "full");
    // A delta on the same base: the root package's documents are inherited.
    let (_, delta_base, deltas) = head_selection(&world);
    assert_eq!((delta_base, deltas), (Some(base), 1));
    let states = coverage(&world);
    assert!(states.contains(&("src/main.rs".into(), "complete".into())));
    assert!(states.contains(&("ws/src/lib.rs".into(), "complete".into())));
}

/// #1840: a root server stopped at its memory bound while a nested-only delta asks it about the
/// step is why the run falls back, not the back-off its next acquisition then meets.
#[test]
fn a_root_server_stopped_at_its_bound_by_the_probe_is_the_fallbacks_cause() {
    let world = resident_world();
    opted_in_with(&world, &["--memory-mib", "256"]);
    let root = root_artifact(&world, 9);
    let ws = ws_artifact(&world, 1);
    world.mode(json!({
        "emit": root,
        "driver": {
            "log": root_log(&world),
            "alloc": 400,
            "hang": world.stub_dir.path().join("hung"),
        },
        "nested": {"src/lib.rs": {
            "emit": ws,
            "driver": {"log": nested_log(&world), "full": {"emit": ws}},
        }},
    }));
    edit(
        &world,
        "ws/src/lib.rs",
        "pub fn ws() { helper(); }\nfn helper() {}\n",
    );
    let records = ended(&world, 2);
    let record = &records[1];
    assert_eq!(record["outcome"], "imported", "{record}");
    assert_eq!(
        record["resident"],
        "resident: failed (limit_exceeded: producer memory over 256 MiB; raise it with --memory-mib on a manual run)"
    );
    assert_eq!(recorded_fallback(&world), "memoryLimit");
    let probe = requests(&world);
    assert!(
        probe.last().unwrap()["from"]
            .as_str()
            .unwrap()
            .starts_with("probe-"),
        "{probe:?}"
    );
}

/// A nested root's session that ran a build script without recording its output names it on
/// that root's record (#1651), after the session asked for a reload and a new one started: the
/// root package's server, which recorded every output, is not named.
#[test]
fn a_nested_sessions_build_script_without_output_is_named_on_its_root() {
    let world = resident_world_with(&[("TRELLIS_TEST_PRODUCER_BUILD_DATA", "1")], checkout);
    opted_in(&world);
    let edited = ws_artifact(&world, 1);
    let root = root_artifact(&world, 9);
    world.mode(json!({
        "emit": root,
        "driver": {"log": root_log(&world), "full": {"emit": root}, "delta": {}},
        "nested": {"src/lib.rs": {
            "emit": edited,
            "driver": {
                "log": nested_log(&world),
                "full": {"emit": edited},
                "reloadOnce": world.stub_dir.path().join("nested-reloaded"),
                "buildScripts": {"ws-0123456789abcdef": false, "dep-89abcdef01234567": true},
            },
        }},
    }));
    edit(
        &world,
        "ws/src/lib.rs",
        "pub fn ws() { helper(); }\nfn helper() {}\n",
    );
    let records = ended(&world, 2);
    let record = &records[1];
    assert_eq!(record["outcome"], "imported", "{record}");
    assert_eq!(record["resident"], "resident: delta (nested roots only)");
    assert!(world.stub_dir.path().join("nested-reloaded").exists());
    let ws = &record["nestedRoots"]["roots"][0];
    assert_eq!((&ws["path"], &ws["via"]), (&json!("ws"), &json!("session")));
    assert_eq!(ws["buildScriptsWithoutOutput"], json!(["ws"]), "{record}");
    assert_eq!(record.get("buildScriptsWithoutOutput"), None, "{record}");
}

/// A nested root whose session ran a build script without output, and then failed, falls back
/// to its one-shot run: no session served it, so its entry carries no note (#1651).
#[test]
fn a_nested_root_served_by_its_one_shot_run_carries_no_session_note() {
    let world = resident_world_with(&[("TRELLIS_TEST_PRODUCER_BUILD_DATA", "1")], checkout);
    opted_in(&world);
    let edited = ws_artifact(&world, 1);
    let root = root_artifact(&world, 9);
    world.mode(json!({
        "emit": root,
        "driver": {"log": root_log(&world), "full": {"emit": root}, "delta": {}},
        "nested": {"src/lib.rs": {
            "emit": edited,
            "driver": {
                "log": nested_log(&world),
                "error": "internal",
                "buildScripts": {"ws-0123456789abcdef": false},
            },
        }},
    }));
    edit(
        &world,
        "ws/src/lib.rs",
        "pub fn ws() { helper(); }\nfn helper() {}\n",
    );
    let records = ended(&world, 2);
    let record = &records[1];
    assert_eq!(record["outcome"], "imported", "{record}");
    // The session was leased and asked: it scanned its target before it failed.
    assert_eq!(nested_requests(&world).len(), 1);
    let ws = &record["nestedRoots"]["roots"][0];
    assert_eq!((&ws["path"], &ws["via"]), (&json!("ws"), &json!("oneShot")));
    assert_eq!(ws.get("buildScriptsWithoutOutput"), None, "{record}");
}

#[test]
fn an_edit_in_the_root_workspace_leaves_nested_roots_alone() {
    let world = resident_world();
    opted_in(&world);
    let marker = marker_lines(&world);

    let path = "src/main.rs";
    let delta = artifact(&world, "root-delta.scip", &[(path, "pkg second().")]);
    resident_mode(
        &world,
        &root_artifact(&world, 9),
        json!({"emit": delta, "reemitted": [path]}),
        &ws_artifact(&world, 0),
    );
    edit(&world, path, "fn main() { second(); }\nfn second() {}\n");
    let records = ended(&world, 2);
    let record = &records[1];
    assert_eq!(record["outcome"], "imported", "{record}");
    assert_eq!(record["resident"], "resident: delta");
    assert_eq!(
        record["nestedRoots"]["roots"][0]["outcome"], "inherited",
        "{record}"
    );
    let last = requests(&world).pop().unwrap();
    assert_eq!(last["op"], "delta");
    assert_eq!(last["changed"], json!([path]));
    // No nested session or producer ran.
    assert!(nested_requests(&world).is_empty());
    assert_eq!(marker_lines(&world), marker);
}

#[test]
fn a_manifest_change_under_a_nested_root_replans_that_root() {
    let world = resident_world();
    opted_in(&world);
    let before = world.record(ended(&world, 1)[0]["runId"].as_str().unwrap())["nestedRoots"]
        ["roots"][0]["key"]
        .clone();

    let ws = ws_artifact(&world, 2);
    resident_mode(&world, &root_artifact(&world, 9), json!({}), &ws);
    let manifest = format!("{}description = \"edited\"\n", package("ws", "")) + "[workspace]\n";
    edit(&world, "ws/Cargo.toml", &manifest);
    let records = ended(&world, 2);
    let record = &records[1];
    assert_eq!(record["outcome"], "imported", "{record}");
    // A manifest is part of the revision's config, so the batch is full; the root package's
    // server was not restarted for an input it never loaded.
    assert_eq!(record["resident"], "resident: full (base components)");
    let root = &record["nestedRoots"]["roots"][0];
    assert_eq!(root["outcome"], "emitted", "{record}");
    assert_ne!(root["key"], before);
    assert_ne!(root["via"], "cache", "{record}");
    assert!(coverage(&world).contains(&("ws/src/lib.rs".into(), "complete".into())));
}

/// A nested edit that is an input of the root package's own build scripts goes through the root
/// server, which asks for a new server, rather than the nested-only delta that would leave the
/// root's evidence stale.
#[test]
fn a_nested_edit_that_is_a_root_build_input_goes_through_the_root_server() {
    let world = resident_world();
    opted_in(&world);
    let ws = ws_artifact(&world, 1);
    let root = root_artifact(&world, 9);
    world.mode(json!({
        "emit": root,
        "driver": {
            "log": root_log(&world),
            "full": {"emit": root},
            "buildInputs": ["ws/src/lib.rs"],
        },
        "nested": {"src/lib.rs": {
            "emit": ws,
            "driver": {"log": nested_log(&world), "full": {"emit": ws}},
        }},
    }));
    edit(
        &world,
        "ws/src/lib.rs",
        "pub fn ws() { input(); }\nfn input() {}\n",
    );
    let records = ended(&world, 2);
    let record = &records[1];
    assert_eq!(record["outcome"], "imported", "{record}");
    assert_eq!(
        record["resident"], "resident: full (inputs changed)",
        "{record}"
    );
    assert_eq!(record["nestedRoots"]["rootEmitted"], true, "{record}");
    let states = coverage(&world);
    assert!(states.contains(&("src/main.rs".into(), "complete".into())));
    assert!(states.contains(&("ws/src/lib.rs".into(), "complete".into())));
}

/// A nested-only delta whose nested documents the import refuses is retried with only the
/// artifact's metadata, on the same base: the root package's evidence stays inherited and the
/// changed root's documents are `failed`.
#[test]
fn a_refused_nested_only_delta_keeps_the_root_evidence_and_fails_the_nested_documents() {
    let world = resident_world_with(&[("TRELLIS_TEST_PRODUCER_BUILD_DATA", "1")], checkout);
    opted_in(&world);
    let (base, _, _) = head_selection(&world);
    let bad = malformed_ws_artifact(&world);
    let root = root_artifact(&world, 9);
    // The session that emits the refused documents ran a build script without output (#1651).
    world.mode(json!({
        "emit": root,
        "driver": {"log": root_log(&world), "full": {"emit": root}, "delta": {}},
        "nested": {"src/lib.rs": {
            "emit": bad,
            "driver": {
                "log": nested_log(&world),
                "full": {"emit": bad},
                "buildScripts": {"ws-0123456789abcdef": false},
            },
        }},
    }));
    edit(
        &world,
        "ws/src/lib.rs",
        "pub fn ws() { broken(); }\nfn broken() {}\n",
    );
    let records = ended(&world, 2);
    let record = &records[1];
    assert_eq!(record["outcome"], "imported", "{record}");
    assert_eq!(record["resident"], "resident: delta (nested roots only)");
    let root = &record["nestedRoots"]["roots"][0];
    assert_eq!(root["outcome"], "failed", "{record}");
    assert!(
        root["error"]
            .as_str()
            .unwrap()
            .starts_with("import_refused"),
        "{record}"
    );
    // Demoted to `failed`, the root is no longer one its session served: no session note.
    assert_eq!(root.get("via"), None, "{record}");
    assert_eq!(root.get("buildScriptsWithoutOutput"), None, "{record}");
    let (_, delta_base, deltas) = head_selection(&world);
    assert_eq!((delta_base, deltas), (Some(base), 1));
    let states = coverage(&world);
    assert!(states.contains(&("src/main.rs".into(), "complete".into())));
    assert!(states.contains(&("ws/src/lib.rs".into(), "failed".into())));
}

/// A nested root's documents come from its own run: a copy the root package's analysis also
/// emits (here a malformed one, which the import would refuse) is dropped.
#[test]
fn a_nested_document_the_root_also_emits_comes_from_the_nested_run() {
    let world = world(&[], checkout);
    let fixture = BatchFixture::from_published(&world.index_db(), &world.checkout.root).synthetic();
    let root = edit_scip(
        &fixture.scip_bytes(
            "rust",
            &[
                DocSpec::new("src/main.rs")
                    .occurrence(&[0, 0, 1], &[], "pkg main().", 1)
                    .symbol("pkg main().", 17, &[]),
                DocSpec::new("ws/src/lib.rs").occurrence(&[0, 0], &[], "pkg copy().", 1),
            ],
        ),
        |index| index.metadata.as_mut().unwrap().project_root = String::new(),
    );
    let root_path = world.stub_dir.path().join("root-with-copy.scip");
    fs::write(&root_path, root).unwrap();
    world.mode(json!({
        "emit": root_path,
        "nested": {"src/lib.rs": {"emit": ws_artifact(&world, 0)}},
    }));
    let run = imported(&world);
    let record = nested_record(&world, &run);
    assert_eq!(record["roots"][0]["outcome"], "emitted", "{record}");
    let states = coverage(&world);
    assert!(states.contains(&("src/main.rs".into(), "complete".into())));
    assert!(states.contains(&("ws/src/lib.rs".into(), "complete".into())));
}

/// The refused request is retired before the retry: a retry that fails ends the run with a
/// terminal record of its own, never as an accepted import it can no longer observe.
#[test]
fn a_retry_that_fails_before_its_submission_ends_the_run() {
    let world = world(
        &[("TRELLIS_TEST_PRODUCER_FAIL_NESTED_RETRY", "1")],
        checkout,
    );
    let bad = malformed_ws_artifact(&world);
    world.mode(json!({
        "emit": root_artifact(&world, 0),
        "nested": {"src/lib.rs": {"emit": bad}},
    }));
    let output = world.run(&[]);
    let run = reply(&output);
    assert_eq!(run["state"], "failed", "{run} {}", stderr(&output));
    let record = world.record(run["runId"].as_str().unwrap());
    assert_eq!(record["state"], "failed", "{record}");
    assert!(record["finishedAt"].is_u64(), "{record}");
    assert_eq!(record["requestId"], Value::Null, "{record}");
}

/// `checkout` with the root package depending on `ws/` by path: the checkout root's analysis
/// loads `ws`'s crate too.
fn named(root: &Path) {
    checkout(root);
    fs::write(
        root.join("Cargo.toml"),
        package("root", "[dependencies]\nws = { path = \"ws\" }\n"),
    )
    .unwrap();
}

/// A manifest edit under a nested root that a `path` entry of the checkout root names is an
/// input of the checkout root's server too: the server restarts and loads it, rather than
/// emitting from stale Cargo metadata.
#[test]
fn a_manifest_edit_under_a_named_root_restarts_the_root_server() {
    let world = resident_world_of(named);
    opted_in(&world);
    let ws = ws_artifact(&world, 2);
    resident_mode(&world, &root_artifact(&world, 9), json!({}), &ws);
    let manifest = format!("{}description = \"edited\"\n", package("ws", "")) + "[workspace]\n";
    edit(&world, "ws/Cargo.toml", &manifest);
    let records = ended(&world, 2);
    let record = &records[1];
    assert_eq!(record["outcome"], "imported", "{record}");
    assert_eq!(
        record["resident"], "resident: full (inputs changed)",
        "{record}"
    );
    assert!(coverage(&world).contains(&("ws/src/lib.rs".into(), "complete".into())));
}

/// The artifact bound counts the batch as written: the root package's copy of a nested
/// document, which batch writing drops, is not charged, so a batch exactly at the bound
/// passes.
#[test]
fn a_dropped_duplicate_is_not_charged_to_the_artifact_bound() {
    let probe = world(&[], checkout);
    let fixture = BatchFixture::from_published(&probe.index_db(), &probe.checkout.root).synthetic();
    let main = DocSpec::new("src/main.rs")
        .occurrence(&[0, 0, 1], &[], "pkg main().", 1)
        .symbol("pkg main().", 17, &[]);
    let strip = |index: &mut scip::types::Index| {
        index.metadata.as_mut().unwrap().project_root = String::new()
    };
    let root_alone = edit_scip(
        &fixture.scip_bytes("rust", std::slice::from_ref(&main)),
        strip,
    );
    let copy = DocSpec::new("ws/src/lib.rs").occurrence(&[0, 0, 1], &[], "pkg copy().", 1);
    let root_full = edit_scip(&fixture.scip_bytes("rust", &[main, copy]), strip);
    // The nested document carries its symbol's information too: larger than the root's copy.
    let ws_doc = DocSpec::new("src/lib.rs")
        .occurrence(&[0, 7, 9], &[], "pkg ws().", 1)
        .symbol("pkg ws().", 17, &[]);
    let ws = edit_scip(&fixture.scip_bytes("rust", &[ws_doc]), strip);
    let ws_rewritten = {
        use protobuf::Message;
        let mut index = scip::types::Index::parse_from_bytes(&ws).unwrap();
        index.metadata = None.into();
        index.documents[0].relative_path = "ws/src/lib.rs".into();
        index.write_to_bytes().unwrap()
    };
    assert!(root_full.len() - root_alone.len() < ws_rewritten.len());
    let bound = root_alone.len() + ws_rewritten.len();
    drop(probe);

    let limits = json!({"graceMs": 100, "artifactBytes": bound}).to_string();
    let world = world(
        &[("TRELLIS_TEST_PRODUCER_LIMITS", limits.as_str())],
        checkout,
    );
    let root_path = world.stub_dir.path().join("root-full.scip");
    fs::write(&root_path, &root_full).unwrap();
    let ws_path = world.stub_dir.path().join("ws-large.scip");
    fs::write(&ws_path, &ws).unwrap();
    world.mode(json!({
        "emit": root_path,
        "nested": {"src/lib.rs": {"emit": ws_path}},
    }));
    let run = imported(&world);
    let record = nested_record(&world, &run);
    assert_eq!(record["roots"][0]["outcome"], "emitted", "{record}");
    assert!(coverage(&world).contains(&("ws/src/lib.rs".into(), "complete".into())));
}

/// The sidecar entries each capture of the stub stores, as `(path, source, status)`, newest
/// capture last; `None` for a capture without a sidecar (#1690 B1a).
fn stored_entries(world: &World) -> Vec<Option<Vec<(String, String, String)>>> {
    let db =
        Connection::open_with_flags(world.index_db(), OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let stored: Vec<Option<Vec<u8>>> = db
        .prepare(
            "SELECT expansions_bytes FROM semantic_raw_captures WHERE producer_id=?1 \
             ORDER BY capture_id",
        )
        .unwrap()
        .query_map([STUB], |row| row.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    stored
        .into_iter()
        .map(|bytes| {
            let sidecar: Value = serde_json::from_slice(&bytes?).unwrap();
            Some(
                sidecar["documents"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|entry| {
                        let text = |key: &str| entry[key].as_str().unwrap().to_owned();
                        (text("path"), text("source"), text("status"))
                    })
                    .collect(),
            )
        })
        .collect()
}

fn entry(path: &str, source: &str, status: &str) -> (String, String, String) {
    (path.into(), source.into(), status.into())
}

/// A batch's sidecar pairs one entry with each document of its one artifact, each naming its
/// part (#1690 B1a): the root server's `resident` entries, a nested session's `resident` ones in
/// checkout paths, and `bare` ones for a root its one-shot run served, or a cache hit stored
/// without entries. A batch with no part that has a sidecar has none, and a nested session's
/// entries are cached with its output, so its next hit gives them as `cache` entries.
#[test]
fn each_part_of_a_mixed_nested_batch_names_its_sidecar_entries() {
    let world = resident_world();
    opted_in(&world);
    // The manual run ran the batch command and `ws/` one-shot: no sidecar. The first automatic
    // run's root server wrote one, and `ws/` came from that one-shot output in the cache.
    let stored = stored_entries(&world);
    assert_eq!(stored.len(), 2, "{stored:?}");
    assert_eq!(stored[0], None);
    assert_eq!(
        stored[1],
        Some(vec![
            entry("src/main.rs", "resident", "complete"),
            entry("ws/src/lib.rs", "bare", "none"),
        ])
    );

    // An edit in `ws/` re-emits it through its session: a nested-only delta whose base has a
    // sidecar, carrying the session's entries in checkout paths.
    let edited = ws_artifact(&world, 1);
    resident_mode(&world, &root_artifact(&world, 9), json!({}), &edited);
    edit(
        &world,
        "ws/src/lib.rs",
        "pub fn ws() { helper(); }\nfn helper() {}\n",
    );
    let records = ended(&world, 2);
    assert_eq!(records[1]["outcome"], "imported", "{}", records[1]);
    assert_eq!(records[1]["nestedRoots"]["roots"][0]["via"], "session");
    let stored = stored_entries(&world);
    assert_eq!(
        stored.last().unwrap(),
        &Some(vec![entry("ws/src/lib.rs", "resident", "complete")]),
        "{stored:?}"
    );

    // A full reconciliation of the root takes `ws/` from the cache the session filled: its
    // entries come back as `cache` entries.
    let root = artifact(
        &world,
        "root-again.scip",
        &[("src/main.rs", "pkg again().")],
    );
    resident_mode(
        &world,
        &root,
        json!({"escalate": "stub", "emit": root}),
        &edited,
    );
    edit(
        &world,
        "src/main.rs",
        "fn main() { again(); }\nfn again() {}\n",
    );
    let records = ended(&world, 3);
    assert_eq!(records[2]["outcome"], "imported", "{}", records[2]);
    assert!(
        records[2]["resident"]
            .as_str()
            .is_some_and(|note| note.starts_with("resident: full")),
        "{}",
        records[2]
    );
    assert_eq!(records[2]["nestedRoots"]["roots"][0]["via"], "cache");
    let stored = stored_entries(&world);
    assert_eq!(
        stored.last().unwrap(),
        &Some(vec![
            entry("src/main.rs", "resident", "complete"),
            entry("ws/src/lib.rs", "cache", "complete"),
        ]),
        "{stored:?}"
    );

    // A manual run runs the batch command: the root's documents have no resident handoff, so
    // they are `bare` beside the cached `ws/` entries.
    let root = artifact(
        &world,
        "root-manual.scip",
        &[("src/main.rs", "pkg manual().")],
    );
    resident_mode(&world, &root, json!({}), &edited);
    let run = imported(&world);
    assert_eq!(nested_record(&world, &run)["roots"][0]["via"], "cache");
    let stored = stored_entries(&world);
    assert_eq!(
        stored.last().unwrap(),
        &Some(vec![
            entry("src/main.rs", "bare", "none"),
            entry("ws/src/lib.rs", "cache", "complete"),
        ]),
        "{stored:?}"
    );
}
