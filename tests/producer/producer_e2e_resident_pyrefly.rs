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

/// #1559: calls with more than one possible target (`tests/fixtures/producers/python-ambiguous`).
const AMBIGUOUS_CALLS: &str = include_str!("../fixtures/producers/python-ambiguous/calls.py");

/// Each `# site:` call's admitted bindings in the head's selected Pyrefly payload for
/// `calls.py`, never a retained producer artifact: resolution, dispatch, declared target and
/// candidates. A site is found by its measured callee byte range, and a target is named
/// `Owner.name@line` from its native declaration in the same revision.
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
    // The published head's revision, as `semantic_coverage` and `revision_documents` key it.
    let revision: String = db
        .query_row(
            "SELECT n.id FROM index_metadata m JOIN native_revisions n \
             ON n.id='pin:v1:'||m.index_generation||':'||m.index_revision WHERE m.singleton=1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let coverage: Vec<(String, Option<i64>)> = db
        .prepare(
            "SELECT state,payload_id FROM semantic_coverage WHERE revision_id=?1 \
             AND producer_id='pyrefly' AND path='calls.py' AND selected=1",
        )
        .unwrap()
        .query_map([&revision], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    let payload = match coverage.as_slice() {
        [(state, Some(payload))] if state == "complete" => *payload,
        other => panic!("calls.py's selected Pyrefly coverage at {revision}: {other:?}"),
    };
    let line_of = |offset: usize| source[..offset].matches('\n').count() + 1;
    let target = |id: Option<Vec<u8>>| -> Value {
        let Some(id) = id else {
            return json!("<external>");
        };
        let (name, start): (String, i64) = db
            .query_row(
                "SELECT CASE WHEN parent.kind='type' THEN parent.name || '.' || d.name \
                 ELSE d.name END, COALESCE(d.name_start, d.start_byte) \
                 FROM revision_documents r \
                 JOIN native_version_declarations d ON d.vid=r.vid \
                 LEFT JOIN native_version_declarations parent \
                 ON parent.vid=d.vid AND parent.syntax_id=d.owner_syntax_id \
                 WHERE r.revision_id=?1 AND r.path='calls.py' AND d.syntax_id=?2",
                rusqlite::params![revision, id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("a bound target is a native declaration of calls.py");
        json!(format!("{name}@{}", line_of(start as usize)))
    };
    let mut result = serde_json::Map::new();
    let mut offset = 0;
    for line in source.split_inclusive('\n') {
        if let Some((code, site)) = line.split_once("# site: ") {
            let end = code.find('(').unwrap();
            let start = code[..end].rfind('.').map_or_else(
                || code.find("return ").unwrap() + "return ".len(),
                |dot| dot + 1,
            );
            let call: Vec<u8> = db
                .query_row(
                    "SELECT c.id FROM native_version_calls c \
                     JOIN revision_documents r ON r.vid=c.vid \
                     WHERE r.revision_id=?1 AND r.path='calls.py' \
                     AND c.callee_start=?2 AND c.callee_end=?3",
                    rusqlite::params![revision, (offset + start) as i64, (offset + end) as i64],
                    |row| row.get(0),
                )
                .unwrap_or_else(|error| {
                    let calls: Vec<(Option<i64>, Option<i64>, Option<String>)> = db
                        .prepare(
                            "SELECT c.callee_start,c.callee_end,c.spelling \
                             FROM native_version_calls c JOIN revision_documents r \
                             ON r.vid=c.vid WHERE r.revision_id=?1 AND r.path='calls.py' \
                             ORDER BY c.start_byte",
                        )
                        .unwrap()
                        .query_map([&revision], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                        .unwrap()
                        .collect::<rusqlite::Result<_>>()
                        .unwrap();
                    panic!(
                        "{site}: no measured call at {}..{} ({error}): {calls:?}",
                        offset + start,
                        offset + end
                    )
                });
            let mut query = db
                .prepare(
                    "SELECT binding_id,resolution,dispatch,declared_internal_syntax_id \
                     FROM semantic_call_bindings WHERE payload_id=?1 AND call_id=?2 \
                     AND join_status='exact' ORDER BY ordinal",
                )
                .unwrap();
            let rows: Vec<(i64, String, String, Option<Vec<u8>>)> = query
                .query_map(rusqlite::params![payload, call], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap();
            let mut bindings = Vec::new();
            for (id, resolution, dispatch, declared) in rows {
                let candidates: Vec<Option<Vec<u8>>> = db
                    .prepare(
                        "SELECT internal_syntax_id FROM semantic_call_candidates \
                         WHERE binding_id=?1 ORDER BY ordinal",
                    )
                    .unwrap()
                    .query_map([id], |r| r.get(0))
                    .unwrap()
                    .collect::<rusqlite::Result<_>>()
                    .unwrap();
                bindings.push(json!({
                    "callee": &code[start..end],
                    "resolution": resolution,
                    "dispatch": dispatch,
                    "declared": declared.map(|id| target(Some(id))),
                    "candidates": candidates.into_iter().map(&target).collect::<Vec<_>>(),
                }));
            }
            result.insert(site.trim().to_owned(), json!(bindings));
        }
        offset += line.len();
    }
    Value::Object(result)
}

/// What each site's source proves: the declarations the call may reach, and whether more than
/// one is possible. `README.md` beside the fixture gives the reasons.
fn expected_sites(edited: bool) -> [(&'static str, &'static [&'static str], bool); 10] {
    [
        ("direct", &["first"], false),
        ("union", &["Left.method", "Right.method"], true),
        ("inferred", &["Left.method", "Right.method"], true),
        ("narrowed", &["Right.method"], false),
        ("overload", &["overloaded"], false),
        ("protocol", &["Runner.method"], false),
        ("reassigned", &["second"], false),
        ("dynamic", &["first", "second"], true),
        ("rebound", &["first", "later"], true),
        if edited {
            ("edited", &["first", "second"], true)
        } else {
            ("edited", &["first"], false)
        },
    ]
}

/// The known limit (#1559, documented in `docs/known-limitations.md`, and reported upstream):
/// Pyrefly's SCIP gives these sites' callee occurrence one symbol, one of the possible targets,
/// so they are admitted `resolved` to it. Each may be that single binding or correct; nothing
/// else. The test prints `KNOWN-LIMIT-CORRECT` when one becomes correct, so the list can be
/// trimmed.
const KNOWN_LIMIT: [&str; 3] = ["union", "inferred", "rebound"];

/// Every way the admitted bindings claim more than the source proves: a single resolved
/// function or method where several are possible (outside `KNOWN_LIMIT`), a target or
/// candidate the source doesn't allow, a method bound with `direct` dispatch, or an ambiguous
/// binding missing a possible target. A call bound, `unknown`, to the variable it calls claims
/// no function. Also the positive control: the unambiguous `first()` binds to `first`,
/// `direct`. Returns the violations and the `KNOWN_LIMIT` sites that hit the limit.
fn violations(sites: &Value, edited: bool) -> (Vec<String>, Vec<&'static str>) {
    let mut found = Vec::new();
    let mut limited = Vec::new();
    let name = |target: &Value| -> String {
        let text = target.as_str().unwrap_or("<none>");
        text.split('@').next().unwrap().to_owned()
    };
    let control = &sites["direct"];
    if !control.as_array().is_some_and(|bindings| {
        !bindings.is_empty()
            && bindings.iter().all(|b| {
                b["resolution"] == "resolved"
                    && b["dispatch"] == "direct"
                    && name(&b["declared"]) == "first"
            })
    }) {
        found.push(format!(
            "direct: the control does not resolve to first: {control}"
        ));
    }
    for (site, possible, ambiguous) in expected_sites(edited) {
        let Some(bindings) = sites[site].as_array() else {
            found.push(format!("{site}: not inspected"));
            continue;
        };
        // The known limit admits one single resolved binding at a listed site, nothing more.
        let known_limit = KNOWN_LIMIT.contains(&site) && bindings.len() == 1;
        for binding in bindings {
            let candidates = binding["candidates"].as_array().unwrap();
            let allowed = |target: &Value| possible.contains(&name(target).as_str());
            match binding["resolution"].as_str().unwrap() {
                "unresolved" if binding["declared"].is_null() && candidates.is_empty() => {}
                "ambiguous" if binding["declared"].is_null() && candidates.len() >= 2 => {
                    for target in possible {
                        if !candidates.iter().any(|c| name(c) == *target) {
                            found.push(format!("{site}: candidates miss {target}: {binding}"));
                        }
                    }
                }
                // A call bound to the variable it calls names that variable, not a body: its
                // dispatch is `unknown`, a boundary (owner ruling 2026-11-13, #977).
                "resolved"
                    if binding["dispatch"] == "unknown"
                        && binding["callee"].as_str()
                            == Some(name(&binding["declared"]).as_str()) => {}
                "resolved" if ambiguous && !known_limit => found.push(format!(
                    "{site}: one resolved target where {possible:?} are possible: {binding}"
                )),
                "resolved" if !allowed(&binding["declared"]) => {
                    found.push(format!("{site}: unsupported target: {binding}"));
                }
                "resolved"
                    if name(&binding["declared"]).contains('.')
                        && binding["dispatch"] != "dynamic" =>
                {
                    found.push(format!("{site}: a method call is not dynamic: {binding}"));
                }
                // The known limit: one of the possible targets, and only for these sites.
                "resolved" if ambiguous => limited.push(site),
                "resolved" => {}
                _ => found.push(format!("{site}: malformed or unexpected: {binding}")),
            }
            for candidate in candidates {
                if !allowed(candidate) {
                    found.push(format!(
                        "{site}: unsupported candidate {candidate}: {binding}"
                    ));
                }
            }
        }
    }
    (found, limited)
}

/// A `KNOWN_LIMIT` site with no single resolved binding and no violation is now correct: say
/// so, so the list can be trimmed.
fn report_known_limit(mode: &str, found: &[String], limited: &[&str]) {
    for site in KNOWN_LIMIT {
        let violated = found.iter().any(|v| v.starts_with(&format!("{site}:")));
        if !violated && !limited.contains(&site) {
            println!("KNOWN-LIMIT-CORRECT {mode}: {site} is correct; trim it from KNOWN_LIMIT");
        }
    }
}

/// Pyrefly in batch mode (the CLI), then resident full and delta emissions after an edit that
/// makes one more site ambiguous, and a fresh batch import of the delta's bytes: no admitted
/// call binding claims more than the source proves, beyond the `KNOWN_LIMIT` sites' single
/// resolved bindings, and the delta's equal the batch's.
fn ambiguous_calls(availability: Availability) -> Option<String> {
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
            // A second document, so that an edit to `calls.py` alone is a delta, not a full
            // emission of everything affected.
            fs::write(root.join("other.py"), "def other() -> int:\n    return 0\n").unwrap();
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
    let from_batch = admitted_sites(&checkout, AMBIGUOUS_CALLS);
    println!("AMBIGUOUS-CALLS batch={from_batch}");
    let (found, batch_limited) = violations(&from_batch, false);
    report_known_limit("batch", &found, &batch_limited);
    let mut found: Vec<_> = found.into_iter().map(|v| format!("batch: {v}")).collect();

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
    assert_ne!(changed, warm);
    edit(&checkout, "calls.py", &changed);
    let records = ended(&checkout, 2);
    assert_eq!(records[1]["outcome"], "imported", "{}", records[1]);
    assert_eq!(records[1]["resident"], "resident: delta", "{}", records[1]);
    let from_delta = admitted_sites(&checkout, &changed);
    println!("AMBIGUOUS-CALLS delta={from_delta}");
    let (delta_found, delta_limited) = violations(&from_delta, true);
    report_known_limit("delta", &delta_found, &delta_limited);
    found.extend(delta_found.into_iter().map(|v| format!("delta: {v}")));

    // No automatic run takes the head the manual run imports.
    support::write_producers_toml(&checkout.root, "");
    batch()?;
    let fresh = admitted_sites(&checkout, &changed);
    assert_eq!(
        from_delta, fresh,
        "the delta's bindings equal a fresh batch's"
    );
    assert!(
        found.is_empty(),
        "admitted call bindings claim more than the source proves:\n{}",
        found.join("\n")
    );
    let line = format!(
        "E2E-EVIDENCE producer=pyrefly ambiguousCalls=batch,delta unexpectedResolvedAmbiguous=0 \
         knownLimit={} knownLimitBatch={} knownLimitDelta={} control=direct \
         deltaEqualsBatch=true",
        KNOWN_LIMIT.join(","),
        batch_limited.join(","),
        delta_limited.join(",")
    );
    println!("{line}");
    Some(line)
}

#[test]
fn pyrefly_admits_no_ambiguous_call_as_resolved_beyond_the_known_limit() {
    ambiguous_calls(Availability::SkipIfUnavailable);
}

#[test]
#[ignore = "strict real-producer evidence: fails when the producer is unavailable"]
fn pyrefly_admits_no_ambiguous_call_as_resolved_beyond_the_known_limit_strict() {
    assert!(ambiguous_calls(Availability::Required).is_some());
}
