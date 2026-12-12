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

#[test]
#[ignore = "strict bound real Pyrefly stored FULL acquisition"]
fn compact_join_1663_pyrefly_stored_proof() {
    crate::producer_e2e_resident::compact_producer_proof(PRODUCER, None);
}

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
/// `kind Owner.name@line` from its native declaration in the same revision (`Owner.` when the
/// declaration is a class's or a function's: `function Left.method@5`,
/// `variable dynamic_site.target@53`, `function first@26`).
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
                "SELECT d.kind || ' ' || CASE WHEN parent.kind IN ('type','function') \
                 THEN parent.name || '.' || d.name ELSE d.name END, \
                 COALESCE(d.name_start, d.start_byte) \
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

/// The exact identity of the fixture declaration that `needles` find, each searched after the
/// previous one, named as `admitted_sites` names a target: `kind Owner.name@line`.
fn declaration(source: &str, kind: &str, name: &str, needles: &[&str]) -> String {
    let (mut from, mut line) = (0, 0);
    for needle in needles {
        let at = from
            + source[from..]
                .find(needle)
                .unwrap_or_else(|| panic!("the fixture has {needle:?} after byte {from}"));
        line = source[..at].matches('\n').count() + 1;
        from = at + needle.len();
    }
    format!("{kind} {name}@{line}")
}

/// What a site's source proves, as exact declaration identities. `README.md` beside the
/// fixture gives the reasons.
struct Expected {
    site: &'static str,
    /// Every declaration the call may reach, with the dispatch a binding to it must have.
    possible: Vec<(String, &'static str)>,
    /// The variable the call is made through, at its first assignment in the site's own
    /// function: a binding may name it with `unknown` dispatch, a boundary that claims no
    /// function (owner ruling 2026-11-13, #977).
    variable: Option<String>,
    /// The known limit (#1559): the single wrong resolved bindings tolerated at this site.
    limit: Vec<(String, &'static str)>,
}

/// The known limit (#1559, documented in `docs/known-limitations.md`, reported upstream as
/// pyrefly-org/pyrefly#5925): Pyrefly's SCIP gives these sites' callee occurrence one symbol,
/// so each is admitted as one `resolved` binding to a target it names in `Expected::limit`.
/// Each site must be either that single binding or correct; nothing else. The test prints
/// `KNOWN-LIMIT-CORRECT` when one becomes correct in both batch and delta mode, so the list
/// can be trimmed, and `KNOWN-LIMIT-SPLIT` when it is correct in one mode only.
const KNOWN_LIMIT: [&str; 3] = ["union", "inferred", "rebound"];

/// The fixture's sites, before (`edited=false`) or after the test's edit.
fn expected_sites(source: &str, edited: bool) -> Vec<Expected> {
    let function = |name: &str| declaration(source, "function", name, &[&format!("def {name}(")]);
    let method = |class: &str| {
        let needles = [&format!("class {class}"), "def method("];
        declaration(source, "function", &format!("{class}.method"), &needles)
    };
    let variable = |owner: &str| {
        let needles = [&format!("def {owner}("), "    target"];
        Some(declaration(
            source,
            "variable",
            &format!("{owner}.target"),
            &needles,
        ))
    };
    let (first, second) = (
        (function("first"), "direct"),
        (function("second"), "direct"),
    );
    let (left, right) = ((method("Left"), "dynamic"), (method("Right"), "dynamic"));
    let site = |site, possible: Vec<(String, &'static str)>, variable| Expected {
        site,
        possible,
        variable,
        limit: Vec::new(),
    };
    vec![
        site("direct", vec![first.clone()], None),
        Expected {
            limit: vec![left.clone(), right.clone()],
            ..site("union", vec![left.clone(), right.clone()], None)
        },
        Expected {
            limit: vec![left.clone(), right.clone()],
            ..site("inferred", vec![left, right.clone()], None)
        },
        site("narrowed", vec![right], None),
        site("overload", vec![(function("overloaded"), "direct")], None),
        site("protocol", vec![(method("Runner"), "dynamic")], None),
        site(
            "reassigned",
            vec![second.clone()],
            variable("reassigned_site"),
        ),
        site(
            "dynamic",
            vec![first.clone(), second.clone()],
            variable("dynamic_site"),
        ),
        // Nothing calls `rebound_site` before the module's last line rebinds `later` to
        // `first`, so the call reaches `first` only; Pyrefly names the `def later` instead.
        Expected {
            limit: vec![(function("later"), "direct")],
            ..site("rebound", vec![first.clone()], None)
        },
        if edited {
            site("edited", vec![first, second], variable("edited_site"))
        } else {
            site("edited", vec![first], variable("edited_site"))
        },
    ]
}

/// What the oracle found in one mode's admitted bindings.
#[derive(Debug, Default)]
struct Verdict {
    /// Every way the bindings claim more than the source proves.
    violations: Vec<String>,
    /// The `KNOWN_LIMIT` sites admitted as their known single wrong binding.
    limited: Vec<&'static str>,
    /// The `KNOWN_LIMIT` sites whose bindings are now exactly right.
    correct: Vec<&'static str>,
}

/// Checks each site's admitted bindings against `expected`. A violation is a single resolved
/// target where several are possible (outside the known limit), a resolved target or dispatch
/// the source doesn't prove, an `unknown` binding to anything but the site's own variable, an
/// ambiguous binding missing a possible target, or a candidate the source doesn't allow. The
/// positive control: the unambiguous `first()` binds to `first`, `direct`. A `KNOWN_LIMIT`
/// site is correct when it has bindings, no violation, and each binding is resolved to its one
/// possible target or ambiguous over every possible target.
fn check_sites(sites: &Value, expected: &[Expected]) -> Verdict {
    let mut verdict = Verdict::default();
    let text = |value: &Value| value.as_str().unwrap_or("<none>").to_owned();
    let first = &expected[0].possible[0];
    let control = &sites["direct"];
    if !control.as_array().is_some_and(|bindings| {
        !bindings.is_empty()
            && bindings.iter().all(|b| {
                b["resolution"] == "resolved"
                    && b["dispatch"] == first.1
                    && text(&b["declared"]) == first.0
            })
    }) {
        let violation = format!("direct: the control does not resolve to {first:?}: {control}");
        verdict.violations.push(violation);
    }
    for Expected {
        site,
        possible,
        variable,
        limit,
    } in expected
    {
        let site = *site;
        let Some(bindings) = sites[site].as_array() else {
            verdict.violations.push(format!("{site}: not inspected"));
            continue;
        };
        let ambiguous = possible.len() > 1;
        let names: Vec<&str> = possible.iter().map(|(name, _)| name.as_str()).collect();
        let before = verdict.violations.len();
        let mut exact = !bindings.is_empty();
        let mut limited = false;
        for binding in bindings {
            let declared = text(&binding["declared"]);
            let dispatch = binding["dispatch"].as_str().unwrap_or("<none>");
            let candidates: Vec<String> = binding["candidates"]
                .as_array()
                .map(|c| c.iter().map(text).collect())
                .unwrap_or_default();
            let found = &mut verdict.violations;
            match binding["resolution"].as_str().unwrap_or("<none>") {
                "unresolved" if binding["declared"].is_null() && candidates.is_empty() => {
                    exact = false;
                }
                "ambiguous" if binding["declared"].is_null() && candidates.len() >= 2 => {
                    for name in &names {
                        if !candidates.iter().any(|c| c == name) {
                            found.push(format!("{site}: candidates miss {name}: {binding}"));
                        }
                    }
                }
                "resolved" if dispatch == "unknown" && variable.as_ref() == Some(&declared) => {
                    exact = false;
                }
                "resolved"
                    if bindings.len() == 1
                        && limit.iter().any(|(n, d)| *n == declared && *d == dispatch) =>
                {
                    limited = true;
                }
                "resolved" if ambiguous => found.push(format!(
                    "{site}: one resolved target where {names:?} are possible: {binding}"
                )),
                "resolved"
                    if possible
                        .iter()
                        .any(|(n, d)| *n == declared && *d == dispatch) => {}
                "resolved" => found.push(format!(
                    "{site}: a target or dispatch the source doesn't prove ({possible:?}): \
                     {binding}"
                )),
                _ => found.push(format!("{site}: malformed or unexpected: {binding}")),
            }
            for candidate in &candidates {
                if !names.contains(&candidate.as_str()) {
                    found.push(format!(
                        "{site}: unsupported candidate {candidate}: {binding}"
                    ));
                }
            }
        }
        let clean = verdict.violations.len() == before;
        if KNOWN_LIMIT.contains(&site) {
            if clean && limited {
                verdict.limited.push(site);
            } else if clean && exact {
                verdict.correct.push(site);
            }
        }
    }
    verdict
}

/// The notices for `KNOWN_LIMIT` sites that are correct in batch or delta mode, for a run
/// whose every assertion passed. The list is shared by both modes, so only a site correct in
/// both may be trimmed; a site correct in one mode alone gets a split notice and no trim
/// advice.
fn known_limit_notices(batch: &Verdict, delta: &Verdict) -> Vec<String> {
    let state = |verdict: &Verdict, site: &str| {
        if verdict.correct.contains(&site) {
            "correct"
        } else if verdict.limited.contains(&site) {
            "still limited"
        } else {
            "neither correct nor limited"
        }
    };
    let mut notices = Vec::new();
    for site in KNOWN_LIMIT {
        match (batch.correct.contains(&site), delta.correct.contains(&site)) {
            (true, true) => notices.push(format!(
                "KNOWN-LIMIT-CORRECT {site}: correct in batch and delta; trim it from KNOWN_LIMIT"
            )),
            (true, false) | (false, true) => notices.push(format!(
                "KNOWN-LIMIT-SPLIT {site}: {} in batch, {} in delta; keep it in KNOWN_LIMIT",
                state(batch, site),
                state(delta, site)
            )),
            (false, false) => {}
        }
    }
    notices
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
    let in_batch = check_sites(&from_batch, &expected_sites(AMBIGUOUS_CALLS, false));
    let mut found: Vec<_> = in_batch
        .violations
        .iter()
        .map(|v| format!("batch: {v}"))
        .collect();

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
    let in_delta = check_sites(&from_delta, &expected_sites(&changed, true));
    found.extend(in_delta.violations.iter().map(|v| format!("delta: {v}")));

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
    for notice in known_limit_notices(&in_batch, &in_delta) {
        println!("{notice}");
    }
    let line = format!(
        "E2E-EVIDENCE producer=pyrefly ambiguousCalls=batch,delta unexpectedResolvedAmbiguous=0 \
         knownLimit={} knownLimitBatch={} knownLimitDelta={} control=direct \
         deltaEqualsBatch=true",
        KNOWN_LIMIT.join(","),
        in_batch.limited.join(","),
        in_delta.limited.join(",")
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

/// The admitted bindings the pinned Pyrefly gives the unedited fixture in batch mode (the
/// strict run's `AMBIGUOUS-CALLS batch=` line), for the oracle's own tests.
fn observed_batch() -> Value {
    let resolved = |callee: &str, dispatch: &str, declared: &str| {
        json!([{"callee": callee, "candidates": [], "declared": declared,
            "dispatch": dispatch, "resolution": "resolved"}])
    };
    json!({
        "direct": resolved("first", "direct", "function first@26"),
        "dynamic": resolved("target", "unknown", "variable dynamic_site.target@53"),
        "edited": resolved("target", "unknown", "variable edited_site.target@58"),
        "inferred": resolved("method", "dynamic", "function Left.method@5"),
        "narrowed": resolved("method", "dynamic", "function Right.method@10"),
        "overload": resolved("overloaded", "direct", "function overloaded@19"),
        "protocol": resolved("method", "dynamic", "function Runner.method@15"),
        "reassigned": resolved("target", "unknown", "variable reassigned_site.target@47"),
        "rebound": resolved("later", "direct", "function later@62"),
        "union": resolved("method", "dynamic", "function Left.method@5"),
    })
}

/// `observed_batch` with one site's single binding changed.
fn mutated(
    site: &str,
    resolution: &str,
    dispatch: &str,
    declared: Value,
    candidates: Value,
) -> Value {
    let mut sites = observed_batch();
    let binding = &mut sites[site][0];
    binding["resolution"] = json!(resolution);
    binding["dispatch"] = json!(dispatch);
    binding["declared"] = declared;
    binding["candidates"] = candidates;
    sites
}

fn unedited(sites: &Value) -> Verdict {
    check_sites(sites, &expected_sites(AMBIGUOUS_CALLS, false))
}

fn violated(verdict: &Verdict, site: &str) -> bool {
    verdict
        .violations
        .iter()
        .any(|v| v.starts_with(&format!("{site}:")))
}

#[test]
fn the_ambiguous_call_oracle_names_the_fixtures_declarations_exactly() {
    let expected = expected_sites(AMBIGUOUS_CALLS, false);
    let site = |name: &str| expected.iter().find(|e| e.site == name).unwrap();
    assert_eq!(
        site("dynamic").variable.as_deref(),
        Some("variable dynamic_site.target@53")
    );
    assert_eq!(
        site("reassigned").variable.as_deref(),
        Some("variable reassigned_site.target@47")
    );
    assert_eq!(
        site("rebound").possible,
        [("function first@26".into(), "direct")]
    );
    assert_eq!(
        site("rebound").limit,
        [("function later@62".into(), "direct")]
    );
    let limited: Vec<_> = expected
        .iter()
        .filter(|e| !e.limit.is_empty())
        .map(|e| e.site)
        .collect();
    assert_eq!(limited, KNOWN_LIMIT);
}

#[test]
fn the_ambiguous_call_oracle_admits_the_observed_bindings_only_as_the_known_limit() {
    let verdict = unedited(&observed_batch());
    assert!(verdict.violations.is_empty(), "{verdict:?}");
    assert_eq!(verdict.limited, KNOWN_LIMIT);
    assert!(verdict.correct.is_empty(), "{verdict:?}");
}

/// Prime's first mutation: `dynamic`'s variable boundary names another function's `target`.
#[test]
fn the_ambiguous_call_oracle_rejects_a_boundary_to_another_functions_variable() {
    let other = json!("variable reassigned_site.target@47");
    let verdict = unedited(&mutated("dynamic", "resolved", "unknown", other, json!([])));
    assert!(violated(&verdict, "dynamic"), "{verdict:?}");
    // The variable's later assignment in its own function is not its declaration either.
    let later = json!("variable reassigned_site.target@48");
    let verdict = unedited(&mutated(
        "reassigned",
        "resolved",
        "unknown",
        later,
        json!([]),
    ));
    assert!(violated(&verdict, "reassigned"), "{verdict:?}");
}

/// Prime's second mutation: `rebound` bound, `unknown`, to the `def later` is no boundary to a
/// variable, so it fails and is not reported correct.
#[test]
fn the_ambiguous_call_oracle_rejects_an_unknown_binding_to_the_rebound_function() {
    let def = json!("function later@62");
    let verdict = unedited(&mutated("rebound", "resolved", "unknown", def, json!([])));
    assert!(violated(&verdict, "rebound"), "{verdict:?}");
    assert!(!verdict.correct.contains(&"rebound"), "{verdict:?}");
    assert!(!verdict.limited.contains(&"rebound"), "{verdict:?}");
}

/// The rebound call reaches `first`: that, `direct`, retires the site; the module variable
/// `later` (line 85) resolved as a function does not.
#[test]
fn the_ambiguous_call_oracle_retires_rebound_only_on_first() {
    let first = json!("function first@26");
    let verdict = unedited(&mutated("rebound", "resolved", "direct", first, json!([])));
    assert!(verdict.violations.is_empty(), "{verdict:?}");
    assert_eq!(verdict.correct, ["rebound"]);
    assert_eq!(verdict.limited, ["union", "inferred"]);
    let variable = json!("variable later@85");
    let verdict = unedited(&mutated(
        "rebound",
        "resolved",
        "direct",
        variable,
        json!([]),
    ));
    assert!(violated(&verdict, "rebound"), "{verdict:?}");
    assert!(verdict.correct.is_empty(), "{verdict:?}");
}

/// A union site retires only when ambiguous over both methods; the known limit keeps the
/// method's `dynamic` dispatch, and a site outside the list gets no limit.
#[test]
fn the_ambiguous_call_oracle_retires_a_union_only_when_ambiguous_over_both() {
    let both = json!(["function Left.method@5", "function Right.method@10"]);
    let verdict = unedited(&mutated("union", "ambiguous", "unknown", Value::Null, both));
    assert!(verdict.violations.is_empty(), "{verdict:?}");
    assert_eq!(verdict.correct, ["union"]);
    let one = json!(["function Left.method@5", "function Runner.method@15"]);
    let verdict = unedited(&mutated("union", "ambiguous", "unknown", Value::Null, one));
    assert!(violated(&verdict, "union"), "{verdict:?}");
    let direct = json!("function Left.method@5");
    let verdict = unedited(&mutated("union", "resolved", "direct", direct, json!([])));
    assert!(violated(&verdict, "union"), "{verdict:?}");
    let first = json!("function first@26");
    let verdict = unedited(&mutated("dynamic", "resolved", "direct", first, json!([])));
    assert!(violated(&verdict, "dynamic"), "{verdict:?}");
}

/// A limited site with a second binding is outside the limit.
#[test]
fn the_ambiguous_call_oracle_rejects_two_bindings_at_a_limited_site() {
    let mut sites = observed_batch();
    let extra = sites["union"][0].clone();
    sites["union"].as_array_mut().unwrap().push(extra);
    let verdict = unedited(&sites);
    assert!(violated(&verdict, "union"), "{verdict:?}");
}

/// Batch correct and delta still limited, or the reverse: a split notice, no trim advice.
#[test]
fn the_ambiguous_call_oracle_does_not_trim_a_site_correct_in_one_mode_only() {
    let both = json!(["function Left.method@5", "function Right.method@10"]);
    let correct = unedited(&mutated("union", "ambiguous", "unknown", Value::Null, both));
    let limited = unedited(&observed_batch());
    assert_eq!(correct.correct, ["union"]);
    assert_eq!(
        known_limit_notices(&correct, &limited),
        [
            "KNOWN-LIMIT-SPLIT union: correct in batch, still limited in delta; keep it in \
          KNOWN_LIMIT"
        ]
    );
    assert_eq!(
        known_limit_notices(&limited, &correct),
        [
            "KNOWN-LIMIT-SPLIT union: still limited in batch, correct in delta; keep it in \
          KNOWN_LIMIT"
        ]
    );
    assert!(known_limit_notices(&limited, &limited).is_empty());
}

/// Correct in both modes: the trim notice.
#[test]
fn the_ambiguous_call_oracle_trims_a_site_correct_in_both_modes() {
    let first = json!("function first@26");
    let correct = unedited(&mutated("rebound", "resolved", "direct", first, json!([])));
    assert_eq!(
        known_limit_notices(&correct, &correct),
        ["KNOWN-LIMIT-CORRECT rebound: correct in batch and delta; trim it from KNOWN_LIMIT"]
    );
}
