//! The real resident Pyrefly driver (#1508). The equality harness compares the driver with
//! `pyrefly check --report-scip` on the probe corpus (with its adversarial and reload probes);
//! and a daemon's automatic runs use a resident server, a full emission first and a delta
//! after, whose evidence equals a full import's at the same revision (the issue's acceptance
//! check). The driver is built outside Trellis's workspace (`tools/resident-pyrefly/build.py
//! build`) and named by `TRELLIS_PYREFLY_DRIVER_BIN`; the pinned `pyrefly` is found on the
//! declared `PATH`. Each test skips with `SKIP producer_unavailable: <reason>` when either is
//! missing (CI), and has a strict `#[ignore]` variant that fails instead. Nothing is installed.
#![cfg(feature = "test-support")]

use crate::producer_auto::Mcp;
use crate::real::{self, Availability};
use crate::support::{self, start_checkout};
use serde_json::{Value, json};
use std::{fs, path::PathBuf, process::Command};

const PRODUCER: &str = "pyrefly";

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The driver binary under test and the `pyrefly` on the declared `PATH`, when both are there.
fn provisioned(availability: Availability) -> Option<(PathBuf, PathBuf)> {
    let driver = std::env::var_os("TRELLIS_PYREFLY_DRIVER_BIN")
        .map(PathBuf::from)
        .filter(|path| path.is_file());
    let path = real::real_producer_env()
        .into_iter()
        .find(|(name, _)| name == "PATH")
        .map(|(_, value)| value)
        .unwrap_or_default();
    let cli = std::env::split_paths(&path)
        .map(|dir| dir.join("pyrefly"))
        .find(|candidate| candidate.is_file());
    match (driver, cli) {
        (Some(driver), Some(cli)) => Some((driver, cli)),
        (driver, _) => {
            let reason = if driver.is_none() {
                "TRELLIS_PYREFLY_DRIVER_BIN names no driver binary"
            } else {
                "no pyrefly on the declared PATH"
            };
            assert!(
                availability == Availability::SkipIfUnavailable,
                "{PRODUCER}: producer_unavailable: {reason}"
            );
            println!("SKIP producer_unavailable: {PRODUCER}: {reason}");
            None
        }
    }
}

/// The equality harness over the probe corpus.
fn harness(availability: Availability) -> Option<String> {
    let (driver, cli) = provisioned(availability)?;
    let scratch = tempfile::tempdir().unwrap();
    let out = scratch.path().join("result.json");
    let fixtures = repo().join("tests/fixtures/resident-pyrefly");
    let output = Command::new("python3")
        .arg("-I")
        .arg(repo().join("tools/resident-pyrefly/harness.py"))
        .arg("--driver")
        .arg(&driver)
        .arg("--pyrefly")
        .arg(&cli)
        .arg("--out")
        .arg(&out)
        .arg("--scratch")
        .arg(scratch.path().join("work"))
        .arg("--corpus")
        .arg(format!(
            "probe={}:{}",
            fixtures.join("probe").display(),
            fixtures.join("probe-steps.json").display()
        ))
        .arg("--site")
        .arg(format!("probe={}", fixtures.join("site").display()))
        .arg("--corpus")
        .arg(format!(
            "producers-python={}",
            real::fixture_dir("python").display()
        ))
        .args(["--generate", "producers-python=4"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "harness failed:\n{stdout}\n{stderr}"
    );
    let result: Value = serde_json::from_slice(&fs::read(&out).unwrap()).unwrap();
    assert_eq!(result["result"], "passed", "{result}");
    let line = format!(
        "E2E-EVIDENCE producer=pyrefly resident harness corpora={} steps={}",
        result["corpora"], result["steps"]
    );
    println!("{line}");
    Some(line)
}

#[test]
fn the_resident_pyrefly_driver_equals_the_cli_on_the_probe_corpus() {
    harness(Availability::SkipIfUnavailable);
}

#[test]
#[ignore = "strict real-producer evidence: fails when the producer is unavailable"]
fn the_resident_pyrefly_driver_equals_the_cli_on_the_probe_corpus_strict() {
    assert!(harness(Availability::Required).is_some());
}

/// Every automatic run record that ended, oldest first.
fn ended(checkout: &support::Checkout, count: usize) -> Vec<Value> {
    let runs = support::state_dir(checkout).join("runs");
    let mut seen = Vec::new();
    trellis::testing::wait_until(&format!("{count} automatic runs ended"), || {
        let mut records: Vec<Value> = fs::read_dir(&runs)
            .map(|entries| {
                entries
                    .flatten()
                    .filter_map(|entry| fs::read(entry.path().join("run.json")).ok())
                    .filter_map(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                    .filter(|record| record["origin"] == "auto" && record["finishedAt"].is_u64())
                    .collect()
            })
            .unwrap_or_default();
        records.sort_by_key(|record| record["createdAt"].as_u64());
        seen = records;
        seen.len() >= count
    });
    seen
}

fn edit(checkout: &support::Checkout, path: &str, text: &str) {
    let revision = || support::producer_status(checkout)["head"]["sourceRevision"].clone();
    let before = revision();
    fs::write(checkout.root.join(path), text).unwrap();
    trellis::testing::wait_until("head moved", || revision() != before);
}

/// `value` without what names a batch, a capture or an answer rather than the evidence.
fn evidence(value: &Value) -> Value {
    const NAMES: [&str; 10] = [
        "provenance",
        "provenanceId",
        "semanticBases",
        "semanticBasisRef",
        "basisRef",
        "basis",
        "requestId",
        "capturedProofId",
        "artifactHash",
        "liveMarker",
    ];
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .filter(|(key, _)| !NAMES.contains(&key.as_str()))
                .map(|(key, value)| (key.clone(), evidence(value)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(evidence).collect()),
        other => other.clone(),
    }
}

/// The semantic answers about `name`: its outgoing calls and its references.
fn answers(mcp: &mut Mcp, name: &str) -> Value {
    let mut symbol = Value::Null;
    trellis::testing::wait_until("the symbol is indexed", || {
        let found = mcp.tool(
            "trellis_find_symbols",
            json!({"schemaVersion": 1, "query": name, "limit": 5}),
        );
        symbol = found["data"]["symbols"][0]["symbolId"].clone();
        symbol.is_string()
    });
    let calls = mcp.tool(
        "trellis_outgoing_calls",
        json!({"schemaVersion": 1, "symbolId": symbol, "limit": 50}),
    );
    let references = mcp.tool(
        "trellis_references",
        json!({"schemaVersion": 1, "symbolId": symbol, "limit": 50}),
    );
    json!({"calls": evidence(&calls["data"]), "references": evidence(&references["data"])})
}

/// A daemon's automatic runs of real Pyrefly through its resident server, and the delta's
/// answers against a full import at the same revision.
fn resident_runs(availability: Availability) -> Option<String> {
    let (driver, _) = provisioned(availability)?;
    let (name, value) = support::auto_intervals(50, 0, 200);
    let mut env = real::real_producer_env();
    env.push((name, value));
    env.push(support::native_watcher());
    env.push((
        "TRELLIS_TEST_PYREFLY_DRIVER".to_owned(),
        driver.display().to_string(),
    ));
    let checkout = start_checkout(
        |root| {
            real::copy_tree(&real::fixture_dir("python"), root);
            fs::create_dir(root.join(".git")).unwrap();
        },
        &env,
    );
    let manual_run = |checkout: &support::Checkout| -> Option<Value> {
        let plan =
            availability.resolve(PRODUCER, real::plan(checkout, PRODUCER, "restricted", &[]))?;
        let hash = plan["planSha256"].as_str().unwrap().to_owned();
        let output = real::producer_command(
            checkout,
            "run",
            PRODUCER,
            &["--trust", "restricted", "--plan-sha256", &hash],
        )
        .output()
        .unwrap();
        let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(reply["outcome"], "imported", "{reply}");
        Some(reply)
    };
    manual_run(&checkout)?;
    support::enable_auto(&checkout.root, PRODUCER, "resident = true");

    edit(
        &checkout,
        "pkg/a.py",
        "def greet(name):\n    return \"hi \" + name\n",
    );
    let records = ended(&checkout, 1);
    assert_eq!(records[0]["outcome"], "imported", "{}", records[0]);
    assert_eq!(records[0]["resident"], "resident: full (first use)");

    // A root pytest config reaches the real server as one of its inputs and restarts it
    // (#1521 review): its new server's first use is a full emission.
    edit(&checkout, "pytest.ini", "[pytest]\npython_files = *.py\n");
    let records = ended(&checkout, 2);
    assert_eq!(records[1]["outcome"], "imported", "{}", records[1]);
    assert_eq!(records[1]["resident"], "resident: full (inputs changed)");

    edit(
        &checkout,
        "pkg/b.py",
        "from pkg.a import greet\n\n\ndef welcome(user):\n    return greet(user) + greet(\"!\")\n",
    );
    let records = ended(&checkout, 3);
    assert_eq!(records[2]["outcome"], "imported", "{}", records[2]);
    assert_eq!(records[2]["resident"], "resident: delta", "{}", records[2]);

    // The issue's acceptance: the delta's evidence equals a full import's.
    let mut mcp = Mcp::handshake(Mcp::start_in(
        &checkout,
        &[],
        checkout.temp.path().join("mcp.stderr"),
    ));
    let from_delta = answers(&mut mcp, "welcome");
    // No automatic run takes the head the manual run imports.
    support::write_producers_toml(&checkout.root, "");
    manual_run(&checkout)?;
    let from_full = answers(&mut mcp, "welcome");
    assert_eq!(from_delta, from_full);
    assert!(
        from_full["calls"].to_string().contains("greet"),
        "the calls are bound: {from_full}"
    );
    let line =
        "E2E-EVIDENCE producer=pyrefly resident runs=full,delta evidenceEqualFull=true".to_owned();
    println!("{line}");
    Some(line)
}

#[test]
fn automatic_runs_use_the_resident_pyrefly_driver() {
    resident_runs(Availability::SkipIfUnavailable);
}

#[test]
#[ignore = "strict real-producer evidence: fails when the producer is unavailable"]
fn automatic_runs_use_the_resident_pyrefly_driver_strict() {
    assert!(resident_runs(Availability::Required).is_some());
}

const AMBIGUOUS_CALLS: &str = include_str!("../fixtures/producers/python-ambiguous/calls.py");

/// Read only the head's selected, admitted payload, never a retained producer artifact.
/// Target names come from the bound declaration in the same native revision.
fn admitted_sites(checkout: &support::Checkout, source: &str) -> Value {
    fn find(dir: &std::path::Path) -> Option<PathBuf> {
        for entry in fs::read_dir(dir).ok()?.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if let Some(found) = find(&path) {
                    return Some(found);
                }
            } else if path.file_name().is_some_and(|name| name == "index.db") {
                return Some(path);
            }
        }
        None
    }
    let db = rusqlite::Connection::open_with_flags(
        find(&checkout.home).expect("admitted index"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let revision = support::producer_status(checkout)["head"]["sourceRevision"]
        .as_str()
        .unwrap()
        .to_owned();
    let payload: i64 = db
        .query_row(
            "SELECT payload_id FROM semantic_coverage WHERE revision_id=?1 \
             AND producer_id='pyrefly' AND path='calls.py' AND selected=1 AND state='complete'",
            [&revision],
            |row| row.get(0),
        )
        .unwrap();
    let target_names = |id: Vec<u8>| -> Vec<String> {
        let mut query = db
            .prepare(
                "SELECT CASE WHEN parent.kind='type' THEN parent.name || '.' || d.name \
             ELSE d.name END FROM revision_documents r \
             JOIN native_version_declarations d ON d.vid=r.vid \
             LEFT JOIN native_version_declarations parent \
             ON parent.vid=d.vid AND parent.syntax_id=d.owner_syntax_id \
             WHERE r.revision_id=?1 AND r.path='calls.py' AND d.syntax_id=?2 ORDER BY 1",
            )
            .unwrap();
        query
            .query_map(rusqlite::params![revision, id], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    };
    let mut result = serde_json::Map::new();
    let mut offset = 0;
    for line in source.split_inclusive('\n') {
        if let Some((_, site)) = line.split_once("# site: ") {
            let end = offset + line.find('(').unwrap();
            let prefix = &line[..end - offset];
            let start = offset
                + prefix.rfind('.').map_or_else(
                    || line.find("return ").unwrap() + "return ".len(),
                    |dot| dot + 1,
                );
            let call: Vec<u8> = db
                .query_row(
                    "SELECT c.id FROM native_version_calls c \
                     JOIN revision_documents r ON r.vid=c.vid \
                     WHERE r.revision_id=?1 AND r.path='calls.py' \
                     AND c.callee_start=?2 AND c.callee_end=?3",
                    rusqlite::params![revision, start as i64, end as i64],
                    |row| row.get(0),
                )
                .expect("fixture site has a measured native call");
            let mut query = db
                .prepare(
                    "SELECT binding_id,resolution,declared_internal_syntax_id,declared_kind \
                 FROM semantic_call_bindings WHERE payload_id=?1 AND call_id=?2 \
                 AND join_status='exact'",
                )
                .unwrap();
            let rows: Vec<(i64, String, Option<Vec<u8>>, Option<String>)> = query
                .query_map(rusqlite::params![payload, call], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap();
            let mut bindings = Vec::new();
            for (id, resolution, declared, kind) in rows {
                let mut candidates = db
                    .prepare(
                        "SELECT internal_syntax_id FROM semantic_call_candidates \
                     WHERE binding_id=?1 ORDER BY ordinal",
                    )
                    .unwrap();
                let candidates: Vec<Option<Vec<u8>>> = candidates
                    .query_map([id], |r| r.get(0))
                    .unwrap()
                    .collect::<rusqlite::Result<_>>()
                    .unwrap();
                assert!(
                    candidates.iter().all(Option::is_some),
                    "unexpected external candidate"
                );
                let candidates: Vec<_> = candidates
                    .into_iter()
                    .map(|id| target_names(id.unwrap()))
                    .collect();
                bindings.push(json!({
                    "resolution": resolution,
                    "kind": kind,
                    "declared": declared.map(&target_names),
                    "candidates": candidates,
                }));
            }
            result.insert(site.trim().to_owned(), json!(bindings));
        }
        offset += line.len();
    }
    Value::Object(result)
}

fn check_sites(sites: &Value, edited: bool) {
    assert!(
        !sites["overload"].as_array().unwrap().is_empty(),
        "positive control: admitted overload binding must be present: {sites}"
    );
    for (site, possible, ambiguous) in [
        ("union", &["Left.method", "Right.method"][..], true),
        ("overload", &["overloaded"][..], false),
        ("protocol", &["Runner.method"][..], false),
        ("reassigned", &["second"][..], false),
        ("dynamic", &["first", "second"][..], true),
        (
            "edited",
            if edited {
                &["first", "second"][..]
            } else {
                &["first"][..]
            },
            edited,
        ),
    ] {
        let bindings = sites[site].as_array().expect("every fixture site inspected");
        for binding in bindings {
            let candidates = binding["candidates"].as_array().unwrap();
            match binding["resolution"].as_str().unwrap() {
                "unresolved" => {
                    assert!(binding["declared"].is_null(), "{site}: {binding}");
                    assert!(binding["kind"].is_null(), "{site}: {binding}");
                    assert!(candidates.is_empty(), "{site}: {binding}");
                }
                "ambiguous" => {
                    assert!(binding["declared"].is_null(), "{site}: {binding}");
                    assert!(binding["kind"].is_null(), "{site}: {binding}");
                    assert!(candidates.len() >= 2, "{site}: {binding}");
                    for target in possible {
                        assert!(
                            candidates.iter().any(|names| names
                                .as_array()
                                .unwrap()
                                .iter()
                                .any(|name| name.as_str().unwrap() == *target)),
                            "{site}: missing {target}: {binding}"
                        );
                    }
                }
                "resolved" => {
                    assert!(!ambiguous, "{site}: unsupported singleton: {binding}");
                    assert_eq!(binding["kind"], "internal", "{site}: {binding}");
                    assert!(candidates.is_empty(), "{site}: {binding}");
                    let names = binding["declared"].as_array().unwrap();
                    assert!(!names.is_empty(), "{site}: unnamed target: {binding}");
                    assert!(
                        names.iter().all(|name| possible
                            .iter()
                            .any(|target| name.as_str().unwrap() == *target)),
                        "{site}: unsupported target: {binding}"
                    );
                }
                other => panic!("{site}: unexpected {other}: {binding}"),
            }
            for names in candidates {
                let names = names.as_array().unwrap();
                assert!(!names.is_empty(), "{site}: unnamed candidate: {binding}");
                assert!(
                    names.iter().all(|name| possible
                        .iter()
                        .any(|target| name.as_str().unwrap() == *target)),
                    "{site}: unsupported candidate: {binding}"
                );
            }
        }
    }
}

fn ambiguous_calls(availability: Availability) -> Option<()> {
    let (driver, _) = provisioned(availability)?;
    let (name, value) = support::auto_intervals(50, 0, 200);
    let mut env = real::real_producer_env();
    env.extend([
        (name, value),
        support::native_watcher(),
        (
            "TRELLIS_TEST_PYREFLY_DRIVER".into(),
            driver.display().to_string(),
        ),
    ]);
    let checkout = start_checkout(
        |root| {
            fs::write(root.join("calls.py"), AMBIGUOUS_CALLS).unwrap();
            fs::create_dir(root.join(".git")).unwrap();
        },
        &env,
    );
    let batch = || {
        let plan =
            availability.resolve(PRODUCER, real::plan(&checkout, PRODUCER, "restricted", &[]))?;
        let output = real::producer_command(
            &checkout,
            "run",
            PRODUCER,
            &[
                "--trust",
                "restricted",
                "--plan-sha256",
                plan["planSha256"].as_str().unwrap(),
            ],
        )
        .output()
        .unwrap();
        let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(reply["outcome"], "imported", "{reply}");
        Some(())
    };
    batch()?;
    let initial = admitted_sites(&checkout, AMBIGUOUS_CALLS);
    println!("AMBIGUOUS-CALLS batch={initial}");
    check_sites(&initial, false);
    support::enable_auto(&checkout.root, PRODUCER, "resident = true");
    let warm = format!("{AMBIGUOUS_CALLS}\n# warm resident\n");
    edit(&checkout, "calls.py", &warm);
    let records = ended(&checkout, 1);
    assert_eq!(records[0]["outcome"], "imported", "{}", records[0]);
    assert_eq!(records[0]["resident"], "resident: full (first use)");
    let changed = warm.replace(
        "target = first  # edit: make ambiguous",
        "target = first if flag else second  # edit: make ambiguous",
    );
    edit(&checkout, "calls.py", &changed);
    let records = ended(&checkout, 2);
    assert_eq!(records[1]["outcome"], "imported", "{}", records[1]);
    assert_eq!(records[1]["resident"], "resident: delta");
    let delta = admitted_sites(&checkout, &changed);
    println!("AMBIGUOUS-CALLS delta={delta}");
    check_sites(&delta, true);
    support::write_producers_toml(&checkout.root, "");
    batch()?;
    let fresh = admitted_sites(&checkout, &changed);
    assert_eq!(delta, fresh);
    Some(())
}

#[test]
fn pyrefly_ambiguous_calls_are_admitted_in_batch_and_delta() {
    ambiguous_calls(Availability::SkipIfUnavailable);
}

#[test]
#[ignore = "strict real-producer evidence: fails when the producer is unavailable"]
fn pyrefly_ambiguous_calls_are_admitted_in_batch_and_delta_strict() {
    assert!(ambiguous_calls(Availability::Required).is_some());
}
