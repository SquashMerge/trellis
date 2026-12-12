//! The real resident scip-typescript driver (#1417). The equality harness compares its deltas,
//! order-coupling probes included, with the CLI at the same revision; and a daemon's automatic
//! runs use a resident server, a full emission first and a delta after. Each test skips with
//! `SKIP producer_unavailable: <reason>` when scip-typescript is not provisioned (CI), and has a
//! strict `#[ignore]` variant that fails instead. Nothing is installed.
#![cfg(feature = "test-support")]

use crate::real::{self, Availability};
use crate::support;
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

const PRODUCER: &str = "scip-typescript";

#[test]
#[ignore = "strict bound real-producer stored-artifact acquisition"]
fn compact_join_1663_typescript_stored_proof() {
    compact_producer_proof(PRODUCER, None);
}

fn proof_env_path(name: &str) -> PathBuf {
    let path =
        PathBuf::from(std::env::var_os(name).unwrap_or_else(|| panic!("missing explicit {name}")));
    assert!(path.is_absolute(), "{name} must be absolute");
    path
}

#[test]
fn compact_join_1663_git_binding() {
    use crate::producer_run::{STUB, World};
    use trellis::semantic_batch::testing;
    let world = World::with_setup(&[], &[], |root| {
        crate::semantic_batch_support::uniform_workspace(root, &["javascript"], 3);
        crate::child::run_cli(
            Command::new("git").args(["init", "-q"]).current_dir(root),
            "proof Git checkout",
        );
        crate::child::run_cli(
            Command::new("git").args(["add", "."]).current_dir(root),
            "stage proof fixture",
        );
        crate::child::run_cli(
            Command::new("git")
                .args([
                    "-c",
                    "user.name=proof-fixture",
                    "-c",
                    "user.email=proof@example.invalid",
                    "-c",
                    "commit.gpgsign=false",
                    "commit",
                    "-qm",
                    "Proof fixture",
                ])
                .current_dir(root),
            "commit proof fixture",
        );
    });
    world.emitting();
    let output = world.run(&[]);
    let reply = crate::child::cli_json(&output, "published proof fixture");
    assert_eq!(reply["outcome"], "imported");
    let daemon =
        trellis::testing::daemon_marker_identity(&world.checkout.home.join("daemon.pid")).unwrap();
    crate::child::run_cli(
        world.checkout.cli().args(["daemon", "stop"]),
        "stop fixture before read-only proof",
    );
    trellis::testing::wait_until("proof fixture daemon exit", || !daemon.matches());
    let root = &world.checkout.root;
    let home = &world.checkout.home;
    let snapshot = || {
        (
            support::workspace_tree_digest(root),
            support::workspace_tree_digest(home),
        )
    };
    let before = snapshot();
    let pinned = testing::compact_join_pin_selection(root, home, STUB, &reply);
    assert!(
        pinned.is_ok(),
        "published Git checkout must bind read-only: {pinned:?}"
    );
    let binding = pinned.unwrap();
    assert_eq!(
        serde_json::to_value(binding.published_revision).unwrap(),
        reply["import"]["publishedRevision"]
    );
    let evidence = tempfile::tempdir().unwrap();
    testing::compact_join_prove_bound_selection(&binding, &evidence.path().join("valid")).unwrap();
    assert_eq!(
        snapshot(),
        before,
        "binding and export must not write workspace or state"
    );
    let marker = root.join(".git/trellis/workspace-id");
    let original = fs::read(&marker).unwrap();
    fs::remove_file(&marker).unwrap();
    let before = snapshot();
    assert!(
        testing::compact_join_pin_selection(root, home, STUB, &reply)
            .unwrap_err()
            .to_string()
            .contains("index_not_ready")
    );
    assert!(
        testing::compact_join_prove_bound_selection(&binding, &evidence.path().join("missing"))
            .is_err()
    );
    assert_eq!(snapshot(), before, "missing marker must not be recreated");
    fs::write(&marker, uuid::Uuid::new_v4().to_string()).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&marker, fs::Permissions::from_mode(0o600)).unwrap();
    }
    let before = snapshot();
    assert!(testing::compact_join_pin_selection(root, home, STUB, &reply).is_err());
    assert!(
        testing::compact_join_prove_bound_selection(&binding, &evidence.path().join("changed"))
            .is_err()
    );
    assert_eq!(
        snapshot(),
        before,
        "changed identity must not activate or replace state"
    );
    fs::write(&marker, original).unwrap();
    assert_eq!(
        testing::compact_join_pin_selection(root, home, STUB, &reply).unwrap(),
        binding
    );
    let mut wrong = reply.clone();
    wrong["import"]["publishedRevision"]["indexRevision"] = 999.into();
    let before = snapshot();
    assert!(testing::compact_join_pin_selection(root, home, STUB, &wrong).is_err());
    assert_eq!(
        snapshot(),
        before,
        "mismatched publication must be read-only"
    );
}

fn proof_cli(binary: &Path, home: &Path) -> Command {
    let mut command =
        trellis::testing::with_native_watcher(trellis::testing::owned(Command::new(binary)));
    command
        .env("HOME", home)
        .env_remove("XDG_CACHE_HOME")
        .env_remove("XDG_DATA_HOME")
        .stdin(std::process::Stdio::null());
    command
}

/// A fresh acquisition must win the daemon election itself. Connecting to an earlier daemon
/// would not prove its watcher environment or associate it with this test's lifetime.
struct ProofDaemon {
    child: std::process::Child,
    binary: PathBuf,
    home: PathBuf,
}

impl ProofDaemon {
    fn start(mut command: Command, binary: &Path, home: &Path, evidence: &Path) -> Self {
        let marker = evidence.join("acquisition-daemon.pid");
        assert!(
            !marker.exists(),
            "fresh acquisition requires a new evidence directory"
        );
        let output = |name| {
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(evidence.join(name))
                .unwrap()
        };
        let child = command
            .arg("daemon")
            .env("TRELLIS_TEST_DAEMON_PID_FILE", &marker)
            .stdout(output("acquisition-daemon.stdout"))
            .stderr(output("acquisition-daemon.stderr"))
            .spawn()
            .unwrap();
        let mut daemon = Self {
            child,
            binary: binary.to_owned(),
            home: home.to_owned(),
        };
        trellis::testing::wait_until("fresh watcher-enabled proof daemon election", || {
            assert!(
                daemon.child.try_wait().unwrap().is_none(),
                "proof daemon did not win election; stop only the acquisition HOME's daemon before retrying; see acquisition-daemon.stderr"
            );
            trellis::testing::daemon_marker_identity(&marker)
                .is_some_and(|identity| identity.matches())
                && fs::read_to_string(&marker).is_ok_and(|pid| pid == daemon.child.id().to_string())
        });
        fs::write(
            evidence.join("acquisition-startup.json"),
            serde_json::to_vec_pretty(&serde_json::json!({
                "daemon": trellis::testing::daemon_marker_identity(&marker),
                "ownerPid": std::process::id(), "nativeWatcher": "on",
                "beforeManualApproval": true, "home": home,
            }))
            .unwrap(),
        )
        .unwrap();
        daemon
    }
}

impl Drop for ProofDaemon {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = proof_cli(&self.binary, &self.home)
                .args(["daemon", "stop"])
                .output();
            // Let the daemon cancel and retire its producer groups before the kill backstop.
            let deadline = std::time::Instant::now() + trellis::testing::HANG_BACKSTOP;
            while self.child.try_wait().ok().flatten().is_none()
                && std::time::Instant::now() < deadline
            {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// External artifact acquisition is not a functional-test latency assertion. Its separate
/// deadline accommodates real first FULLs; every sample/exit leaves bounded phase diagnostics.
struct ProofObservation {
    deadline: std::time::Instant,
    allowance: std::time::Duration,
    evidence: PathBuf,
}

impl ProofObservation {
    fn new(allowance: std::time::Duration, evidence: PathBuf) -> Self {
        Self {
            deadline: std::time::Instant::now() + allowance,
            allowance,
            evidence,
        }
    }

    fn wait<T>(
        &self,
        phase: &str,
        mut sample: impl FnMut(&mut Value) -> anyhow::Result<Option<T>>,
    ) -> anyhow::Result<T> {
        let mut polls = 0u64;
        loop {
            polls += 1;
            let mut last = Value::Null;
            let sampled = sample(&mut last);
            let timed_out = std::time::Instant::now() >= self.deadline;
            let result = match &sampled {
                Err(_) => "failed",
                Ok(Some(_)) => "ready",
                Ok(None) if timed_out => "timeout",
                Ok(None) => "waiting",
            };
            fs::write(
                &self.evidence,
                serde_json::to_vec_pretty(&serde_json::json!({
                    "phase": phase, "result": result, "polls": polls,
                    "acquisitionDeadlineSecs": self.allowance.as_secs(), "last": last,
                    "error": sampled.as_ref().err().map(|error| format!("{error:#}")),
                }))?,
            )?;
            if let Some(value) = sampled? {
                return Ok(value);
            }
            anyhow::ensure!(
                !timed_out,
                "{phase}: acquisition deadline exceeded; see {}",
                self.evidence.display()
            );
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
    }
}

fn proof_auto_ready(status: &Value, producer: &str) -> anyhow::Result<bool> {
    let entry = status["producers"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["name"] == producer))
        .ok_or_else(|| anyhow::anyhow!("missing producer status: {producer}"))?;
    anyhow::ensure!(
        !matches!(
            entry["autoRun"]["state"].as_str(),
            Some("invalidConfig" | "needsApproval" | "failed")
        ),
        "automatic acquisition refused: {entry}"
    );
    Ok(entry["autoRun"]["enabled"] == true && entry["resident"]["enabled"] == true)
}

fn proof_resident_record(
    records: Vec<trellis::producer::state::RunRecord>,
    previous: &std::collections::BTreeSet<String>,
    producer: &str,
    revision: &str,
) -> anyhow::Result<Option<trellis::producer::state::RunRecord>> {
    use trellis::producer::state::{RunOrigin, RunState};
    let mut candidates = records.into_iter().filter(|record| {
        !previous.contains(&record.run_id)
            && record.producer == producer
            && record.origin == RunOrigin::Auto
            && record.source_revision == revision
    });
    let Some(record) = candidates.next() else {
        return Ok(None);
    };
    anyhow::ensure!(
        candidates.next().is_none(),
        "ambiguous automatic acquisition at {revision}"
    );
    if !record.state.is_terminal() {
        return Ok(None);
    }
    anyhow::ensure!(
        record.state == RunState::Done
            && record.outcome.as_deref() == Some("imported")
            && record.resident.as_deref() == Some("resident: full (first use)")
            && record.finished_at.is_some()
            && record.request_id.is_some(),
        "unsuccessful first resident FULL: {record:?}"
    );
    Ok(Some(record))
}

#[test]
fn compact_join_1663_acquisition_boundary() {
    use crate::producer_resident_delta::{USE, mode};
    use crate::producer_run::STUB;
    use trellis::{
        producer::state::{RunRecord, StateDir},
        semantic_batch::testing,
        store::topology::{TopologyRoots, WorkspaceIdentity},
    };
    let world =
        crate::producer_resident_rust::native_world("rust", "TRELLIS_TEST_RA_DRIVER", &[USE], &[]);
    // Replace the setup-only daemon before any approval, just as a fresh external acquisition
    // must do. The acquired daemon uses exactly the external startup path, with the stub driver.
    support::stop_daemon(&world.checkout.home);
    let evidence = tempfile::tempdir().unwrap();
    let binary = Path::new(env!("CARGO_BIN_EXE_trellis"));
    let mut command = proof_cli(binary, &world.checkout.home);
    command.envs(world.env.iter().map(|(key, value)| (key, value)));
    assert!(
        command
            .get_envs()
            .any(|(key, value)| key == trellis::testing::NATIVE_WATCHER_ENV
                && value == Some(std::ffi::OsStr::new("on")))
    );
    assert!(
        command
            .get_envs()
            .any(|(key, value)| key == trellis::testing::OWNER_PID_ENV
                && value == Some(std::ffi::OsStr::new(&std::process::id().to_string())))
    );
    let _daemon = ProofDaemon::start(command, binary, &world.checkout.home, evidence.path());
    assert!(!proof_auto_ready(&world.status(), STUB).unwrap());
    let manual = crate::producer_auto::approve(&world, &[USE]);
    assert_eq!(manual["origin"], "manual");
    mode(&world, None, serde_json::json!({}));
    let roots = TopologyRoots::isolated_for_tests(
        support::cache_dir(&world.checkout.home),
        support::data_dir(&world.checkout.home),
    );
    let identity =
        WorkspaceIdentity::discover_unattached(Some(&world.checkout.root), &world.checkout.root)
            .unwrap()
            .attach_existing_marker_readonly()
            .unwrap();
    let state = StateDir::existing(&roots, &identity).unwrap().unwrap();
    let previous = state
        .runs()
        .unwrap()
        .into_iter()
        .map(|record| record.run_id)
        .collect();
    support::enable_auto(
        &world.checkout.root,
        STUB,
        "resident = true\nloadGate = false\nbatteryGate = false",
    );
    let observation = ProofObservation::new(
        trellis::testing::HANG_BACKSTOP,
        evidence.path().join("boundary.json"),
    );
    let active: Value = observation
        .wait("configuration active", |last| {
            let status = world.status();
            *last = status.clone();
            Ok(proof_auto_ready(&status, STUB)?.then_some(status))
        })
        .unwrap();
    let before = active["head"]["sourceRevision"].as_str().unwrap();
    fs::write(
        world.checkout.root.join("javascript/u00000.js"),
        "function first() { g(); }\n",
    )
    .unwrap();
    let edited: Value = observation
        .wait("watcher edited revision", |last| {
            let status = world.status();
            *last = status.clone();
            assert!(proof_auto_ready(&status, STUB)?);
            Ok((status["head"]["sourceRevision"] != before).then_some(status))
        })
        .unwrap();
    let revision = edited["head"]["sourceRevision"].as_str().unwrap();
    world.wait_hook(USE);
    mode(
        &world,
        None,
        serde_json::json!({"full": {"emit": world.artifact(|_| {})}}),
    );
    world.release_hook(USE);
    let selected: RunRecord = observation
        .wait("matching terminal resident FULL", |last| {
            let records = state.runs()?;
            *last = serde_json::to_value(&records)?;
            proof_resident_record(records, &previous, STUB, revision)
        })
        .unwrap();
    assert_eq!(selected.source_revision, revision);
    let binding = testing::compact_join_pin_selection(
        &world.checkout.root,
        &world.checkout.home,
        STUB,
        &serde_json::to_value(&selected).unwrap(),
    )
    .unwrap();
    assert_eq!(binding.request_id, selected.request_id.clone().unwrap());
    assert!(
        support::request_rows(&world.checkout)
            .iter()
            .any(|(id, state, error)| id == &binding.request_id
                && state == "done"
                && error.is_none())
    );
    let mut wrong_revision = selected.clone();
    wrong_revision.source_revision = before.to_owned();
    assert!(
        proof_resident_record(vec![wrong_revision], &previous, STUB, revision)
            .unwrap()
            .is_none()
    );
    let mut missing_request = selected;
    missing_request.request_id = None;
    assert!(proof_resident_record(vec![missing_request], &previous, STUB, revision).is_err());
    let mut disabled = active;
    disabled["producers"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|entry| entry["name"] == STUB)
        .unwrap()["resident"]["enabled"] = false.into();
    assert!(
        !proof_auto_ready(&disabled, STUB).unwrap(),
        "an enabled auto flag alone is not resident readiness"
    );
    let timeout_path = evidence.path().join("timeout.json");
    let expired = ProofObservation::new(std::time::Duration::ZERO, timeout_path.clone());
    assert!(
        expired
            .wait::<()>("configuration inactive", |last| {
                *last = disabled.clone();
                Ok(None)
            })
            .unwrap_err()
            .to_string()
            .contains("acquisition deadline exceeded")
    );
    let diagnostic: Value = serde_json::from_slice(&fs::read(timeout_path).unwrap()).unwrap();
    assert_eq!(diagnostic["result"], "timeout");
    assert_eq!(diagnostic["polls"], 1);
    assert_eq!(diagnostic["last"], disabled);
}

/// External selectors use the caller's private checkout and binary, never the default fixture
/// or the operator HOME. A missing run JSON requires a new evidence directory and no running
/// daemon at HOME; pinned tool overrides must already be in the environment. The selector
/// starts its owned watcher-enabled daemon before approval. Existing exact publications can
/// be reused, but only an already automatic first FULL can satisfy a resident-edit selector.
pub(crate) fn compact_producer_proof(
    producer: &str,
    resident_edit: Option<&str>,
) -> trellis::semantic_batch::testing::CompactProofBinding {
    use sha2::Digest;
    use trellis::{
        producer::state::StateDir,
        semantic_batch::testing,
        store::topology::{TopologyRoots, WorkspaceIdentity},
    };
    assert_eq!(std::env::var("TRELLIS_1663_PRODUCER").unwrap(), producer);
    assert!(
        std::env::var_os("MIMIR_HEAVY_LOCK_HELD").is_some(),
        "external acquisition requires the shared lease"
    );
    let root = fs::canonicalize(proof_env_path("TRELLIS_1663_WORKSPACE")).unwrap();
    let home = fs::canonicalize(proof_env_path("TRELLIS_1663_HOME")).unwrap();
    let binary = proof_env_path("TRELLIS_1663_TRELLIS_BIN");
    assert!(binary.is_file());
    let run_json = proof_env_path("TRELLIS_1663_RUN_JSON");
    let evidence = run_json.parent().unwrap();
    let fresh = !run_json.is_file();
    if !fresh && resident_edit.is_some() {
        let record: Value = serde_json::from_slice(&fs::read(&run_json).unwrap()).unwrap();
        assert!(
            record["resident"] == "resident: full (first use)" && record["origin"] == "auto",
            "reuse requires an already successful first resident FULL; otherwise use a new run JSON and a fresh private daemon, before manual approval"
        );
    }
    if !run_json.is_file() || resident_edit.is_some() {
        assert_eq!(
            fs::canonicalize(std::env::var_os("HOME").unwrap()).unwrap(),
            home,
            "acquisition HOME must be private and explicit"
        );
    }
    let commands = std::cell::RefCell::new(Vec::new());
    let mut action = "reuse";
    let mut edit_evidence = Value::Null;
    let _daemon =
        fresh.then(|| ProofDaemon::start(proof_cli(&binary, &home), &binary, &home, evidence));
    let command = |args: &[&str]| {
        let output = proof_cli(&binary, &home)
            .args(args)
            .arg("--workspace")
            .arg(&root)
            .output()
            .unwrap();
        let ordinal = commands.borrow().len();
        fs::write(
            evidence.join(format!("acquire-{ordinal}.stdout")),
            &output.stdout,
        )
        .unwrap();
        fs::write(
            evidence.join(format!("acquire-{ordinal}.stderr")),
            &output.stderr,
        )
        .unwrap();
        commands.borrow_mut().push(serde_json::json!({
            "argv": args, "workspace": root, "exit": output.status.code(),
        }));
        fs::write(
            evidence.join("acquisition-commands.json"),
            serde_json::to_vec_pretty(&*commands.borrow()).unwrap(),
        )
        .unwrap();
        assert!(
            output.status.success(),
            "proof command {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    };
    if fresh {
        action = "manual-full";
        command(&["index"]);
        let status: Value = serde_json::from_slice(&command(&["producer", "status"])).unwrap();
        fs::write(
            evidence.join("before-approval.json"),
            serde_json::to_vec_pretty(&status).unwrap(),
        )
        .unwrap();
        let entry = status["producers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["name"] == producer)
            .unwrap();
        assert!(
            entry["autoRun"]["enabled"] == false && entry["resident"]["enabled"] == false,
            "fresh manual approval requires automatic/resident configuration off initially: {entry}"
        );
        let trust = if producer == "scip-typescript" {
            "restricted"
        } else {
            "trusted"
        };
        let plan: Value = serde_json::from_slice(&command(&[
            "producer",
            "plan",
            "--producer",
            producer,
            "--trust",
            trust,
            "--timeout-secs",
            "1800",
        ]))
        .unwrap();
        let hash = plan["planSha256"].as_str().expect("planSha256");
        let reply = command(&[
            "producer",
            "run",
            "--producer",
            producer,
            "--trust",
            trust,
            "--timeout-secs",
            "1800",
            "--plan-sha256",
            hash,
        ]);
        fs::write(evidence.join("manual-full.json"), &reply).unwrap();
        fs::write(&run_json, reply).unwrap();
    }
    let manual: Value = serde_json::from_slice(&fs::read(&run_json).unwrap()).unwrap();
    assert_eq!(manual["state"], "done");
    assert_eq!(manual["outcome"], "imported");
    assert_eq!(manual["producer"], producer);
    if let Some(edit_path) = resident_edit
        && manual["resident"] != "resident: full (first use)"
    {
        action = "resident-first-full";
        let roots =
            TopologyRoots::isolated_for_tests(support::cache_dir(&home), support::data_dir(&home));
        let identity = WorkspaceIdentity::discover_unattached(Some(&root), &root).unwrap();
        let identity = identity.attach_existing_marker_readonly().unwrap();
        let state = StateDir::existing(&roots, &identity)
            .unwrap()
            .expect("preserved producer state");
        let previous: std::collections::BTreeSet<_> = state
            .runs()
            .unwrap()
            .into_iter()
            .map(|r| r.run_id)
            .collect();
        support::enable_auto(
            &root,
            producer,
            "resident = true\nloadGate = false\nbatteryGate = false",
        );
        let observation = ProofObservation::new(
            std::time::Duration::from_secs(900),
            evidence.join("resident-observation.json"),
        );
        let active: Value = observation
            .wait("automatic/resident configuration active", |last| {
                let status: Value = serde_json::from_slice(&command(&["producer", "status"]))?;
                *last = status.clone();
                Ok(proof_auto_ready(&status, producer)?.then_some(status))
            })
            .unwrap();
        fs::write(
            evidence.join("configuration-active.json"),
            serde_json::to_vec_pretty(&active).unwrap(),
        )
        .unwrap();
        let before_revision = active["head"]["sourceRevision"].as_str().unwrap();
        let file = root.join(edit_path);
        let mut text = fs::read_to_string(&file).unwrap();
        let before = hex::encode(sha2::Sha256::digest(text.as_bytes()));
        text.push_str("\n// compact document-range proof acquisition\n");
        edit_evidence = serde_json::json!({
            "path": edit_path, "beforeSha256": before,
            "afterSha256": hex::encode(sha2::Sha256::digest(text.as_bytes())),
            "beforeSourceRevision": before_revision,
        });
        fs::write(&file, text).unwrap();
        fs::write(
            evidence.join("edited-source.json"),
            serde_json::to_vec_pretty(&edit_evidence).unwrap(),
        )
        .unwrap();
        let edited: Value = observation
            .wait("watcher captured edited native revision", |last| {
                let status: Value = serde_json::from_slice(&command(&["producer", "status"]))?;
                *last = status.clone();
                anyhow::ensure!(
                    proof_auto_ready(&status, producer)?,
                    "automatic/resident flags lost after edit"
                );
                let revision = status["head"]["sourceRevision"]
                    .as_str()
                    .ok_or_else(|| anyhow::anyhow!("missing captured edit revision"))?;
                Ok((revision != before_revision).then_some(status))
            })
            .unwrap();
        fs::write(
            evidence.join("edited-native.json"),
            serde_json::to_vec_pretty(&edited).unwrap(),
        )
        .unwrap();
        let expected_revision = edited["head"]["sourceRevision"].as_str().unwrap();
        edit_evidence["sourceRevision"] = expected_revision.into();
        fs::write(
            evidence.join("edited-source.json"),
            serde_json::to_vec_pretty(&edit_evidence).unwrap(),
        )
        .unwrap();
        let selected = observation
            .wait("bound first resident FULL publication", |last| {
                let records = state.runs()?;
                *last = serde_json::to_value(
                    records
                        .iter()
                        .filter(|record| !previous.contains(&record.run_id))
                        .collect::<Vec<_>>(),
                )?;
                proof_resident_record(records, &previous, producer, expected_revision)
            })
            .unwrap();
        fs::write(&run_json, serde_json::to_vec_pretty(&selected).unwrap()).unwrap();
    }
    let binding = testing::compact_join_pin_from_env().unwrap();
    let binding_path = proof_env_path("TRELLIS_1663_BINDING");
    fs::write(&binding_path, serde_json::to_vec_pretty(&binding).unwrap()).unwrap();
    let bundle = proof_env_path("TRELLIS_1663_BUNDLE");
    let proof = bundle.with_file_name("stored-producer-proof");
    let compared = testing::compact_join_prove_bound_selection(&binding, &proof).unwrap();
    assert_eq!(compared["result"], "passed");
    if !edit_evidence.is_null() {
        use std::io::BufRead;
        let mut source = None;
        for row in
            std::io::BufReader::new(fs::File::open(proof.join("sources.jsonl")).unwrap()).lines()
        {
            let row: Value = serde_json::from_str(&row.unwrap()).unwrap();
            if row["document"]["key"]["path"] == edit_evidence["path"] {
                assert!(source.replace(row).is_none(), "ambiguous edited source");
            }
        }
        assert_eq!(
            source.expect("edited source in captured native inventory")["storedSha256"],
            edit_evidence["afterSha256"]
        );
    }
    fs::write(
        run_json.parent().unwrap().join("acquisition.json"),
        serde_json::to_vec_pretty(&serde_json::json!({
            "producer": producer, "action": action, "commands": commands.into_inner(),
            "runId": binding.run_id, "publishedRevision": binding.published_revision,
            "storedProof": proof, "edit": edit_evidence,
        }))
        .unwrap(),
    )
    .unwrap();
    println!(
        "1663 acquisition producer={producer} action={action} runId={} storedProof=passed",
        binding.run_id
    );
    binding
}

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The pinned package's directory, from the launcher on the declared `PATH`.
fn package(availability: Availability) -> Option<PathBuf> {
    let path = real::real_producer_env()
        .into_iter()
        .find(|(name, _)| name == "PATH")
        .map(|(_, value)| value)
        .unwrap_or_default();
    let found = std::env::split_paths(&path)
        .map(|dir| dir.join(PRODUCER))
        .find(|candidate| candidate.is_file())
        .and_then(|launcher| fs::canonicalize(launcher).ok())
        .and_then(|main| {
            main.ancestors()
                .skip(1)
                .take(4)
                .find(|dir| {
                    dir.join("dist/src/main.js").is_file()
                        && fs::read_to_string(dir.join("package.json"))
                            .is_ok_and(|text| text.contains("\"@sourcegraph/scip-typescript\""))
                })
                .map(Path::to_path_buf)
        });
    if found.is_none() {
        assert!(
            availability == Availability::SkipIfUnavailable,
            "{PRODUCER}: producer_unavailable: no scip-typescript package on the declared PATH"
        );
        println!("SKIP producer_unavailable: {PRODUCER}: no scip-typescript package");
    }
    found
}

fn node() -> Option<PathBuf> {
    let path = real::real_producer_env()
        .into_iter()
        .find(|(name, _)| name == "PATH")
        .map(|(_, value)| value)
        .unwrap_or_default();
    std::env::split_paths(&path)
        .map(|dir| dir.join("node"))
        .find(|candidate| candidate.is_file())
}

/// Run the equality harness over the order probe, the union-member probe and the mixed
/// TypeScript fixture.
fn harness(availability: Availability) -> Option<String> {
    let package = package(availability)?;
    let node = node().expect("node beside a provisioned scip-typescript");
    let scratch = tempfile::tempdir().unwrap();
    let out = scratch.path().join("result.json");
    let fixtures = repo().join("tests/fixtures");
    let output = Command::new(node)
        .arg(repo().join("tools/resident-ts/harness.mjs"))
        .arg("--package")
        .arg(&package)
        .arg("--out")
        .arg(&out)
        .arg("--scratch")
        .arg(scratch.path().join("work"))
        .arg("--corpus")
        .arg(format!(
            "order-probe={}:{}",
            fixtures.join("resident-ts/order-probe").display(),
            fixtures
                .join("resident-ts/order-probe-steps.json")
                .display()
        ))
        .arg("--corpus")
        .arg(format!(
            "union-order={}:{}",
            fixtures.join("resident-ts/union-order").display(),
            fixtures
                .join("resident-ts/union-order-steps.json")
                .display()
        ))
        .arg("--corpus")
        .arg(format!(
            "typescript-mixed={}",
            fixtures.join("typescript-mixed").display()
        ))
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "harness failed:\n{stderr}");
    let result: Value = serde_json::from_slice(&fs::read(&out).unwrap()).unwrap();
    assert_eq!(result["result"], "passed", "{result}");
    let line = format!(
        "E2E-EVIDENCE producer=scip-typescript resident harness steps={} corpora={}",
        result["steps"], result["corpora"]
    );
    println!("{line}");
    Some(line)
}

#[test]
fn the_resident_driver_equals_the_cli_on_its_probes() {
    harness(Availability::SkipIfUnavailable);
}

#[test]
#[ignore = "strict real-producer evidence: fails when the producer is unavailable"]
fn the_resident_driver_equals_the_cli_on_its_probes_strict() {
    assert!(harness(Availability::Required).is_some());
}

/// Every run record of the checkout's automatic runs that ended, oldest first.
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

/// A daemon's automatic runs of real scip-typescript through its resident server.
fn resident_runs(availability: Availability) -> Option<String> {
    let fixture = repo().join("tests/fixtures/resident-ts/order-probe");
    let (name, value) = support::auto_intervals(50, 0, 200);
    let checkout = support::start_checkout(
        |root| real::copy_tree(&fixture, root),
        &[
            (
                trellis::testing::NATIVE_WATCHER_ENV.to_owned(),
                "on".to_owned(),
            ),
            (name, value),
        ],
    );
    let plan =
        availability.resolve(PRODUCER, real::plan(&checkout, PRODUCER, "restricted", &[]))?;
    let hash = plan["planSha256"].as_str().unwrap().to_owned();
    let output = real::producer_command(
        &checkout,
        "run",
        PRODUCER,
        &["--trust", "restricted", "--plan-sha256", &hash],
    )
    .output()
    .unwrap();
    let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(reply["outcome"], "imported", "{reply}");
    support::enable_auto(&checkout.root, PRODUCER, "resident = true");

    edit(
        &checkout,
        "a.ts",
        "export function first() { const s = AbortSignal.timeout(7); return { s, retries: 1 }; }\n",
    );
    // On a target the pin's delta mode does not name, the resident driver emits in full only
    // (#1558, #1575).
    let qualified = trellis::producer_pin::pinned_producer_by_id(PRODUCER)
        .is_some_and(|pin| trellis::producer_pin::delta_qualified(&pin));
    let (first, expected) = if qualified {
        ("resident: full (first use)", "resident: delta")
    } else {
        (
            "resident: full (not qualified)",
            "resident: full (not qualified)",
        )
    };
    let records = ended(&checkout, 1);
    assert_eq!(records[0]["outcome"], "imported", "{}", records[0]);
    assert_eq!(records[0]["resident"], first, "{}", records[0]);

    edit(
        &checkout,
        "b.ts",
        "export function second() { const local = 3; const t = AbortSignal.timeout(local); return t; }\n",
    );
    let records = ended(&checkout, 2);
    assert_eq!(records[1]["outcome"], "imported", "{}", records[1]);
    assert_eq!(records[1]["resident"], expected, "{}", records[1]);
    let line = format!("E2E-EVIDENCE producer=scip-typescript resident runs={expected}");
    println!("{line}");
    Some(line)
}

#[test]
fn automatic_runs_use_the_resident_driver() {
    resident_runs(Availability::SkipIfUnavailable);
}

#[test]
#[ignore = "strict real-producer evidence: fails when the producer is unavailable"]
fn automatic_runs_use_the_resident_driver_strict() {
    assert!(resident_runs(Availability::Required).is_some());
}

/// #1511: an Angular-style checkout's automatic runs. Its root references an app and a spec
/// project, so the resident driver, which serves one program, does not serve it: each
/// automatic run uses the batch command, says why, and covers every app and spec file.
fn multi_project_runs(availability: Availability) -> Option<String> {
    let fixture = repo().join("tests/fixtures/typescript-angular");
    let (name, value) = support::auto_intervals(50, 0, 200);
    let checkout = support::start_checkout(
        |root| real::copy_tree(&fixture, root),
        &[
            (
                trellis::testing::NATIVE_WATCHER_ENV.to_owned(),
                "on".to_owned(),
            ),
            (name, value),
        ],
    );
    let plan =
        availability.resolve(PRODUCER, real::plan(&checkout, PRODUCER, "restricted", &[]))?;
    let hash = plan["planSha256"].as_str().unwrap().to_owned();
    let output = real::producer_command(
        &checkout,
        "run",
        PRODUCER,
        &["--trust", "restricted", "--plan-sha256", &hash],
    )
    .output()
    .unwrap();
    let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(reply["outcome"], "imported", "{reply}");
    support::enable_auto(&checkout.root, PRODUCER, "resident = true");

    edit(
        &checkout,
        "src/app/hero.service.ts",
        "export interface Hero { id: number; name: string }\nexport class HeroService {\n  list(): Hero[] {\n    return [];\n  }\n}\n",
    );
    let records = ended(&checkout, 1);
    assert_eq!(records[0]["outcome"], "imported", "{}", records[0]);
    assert_eq!(
        records[0]["resident"], "resident: project references unsupported",
        "{}",
        records[0]
    );
    assert_eq!(records[0]["coverage"]["documents"], 6, "{}", records[0]);
    assert_eq!(
        records[0]["coverage"]["warning"],
        Value::Null,
        "{}",
        records[0]
    );
    let line = "E2E-EVIDENCE producer=scip-typescript resident=projectReferences fallback=batch documents=6".to_owned();
    println!("{line}");
    Some(line)
}

#[test]
fn multi_project_checkouts_fall_back_to_the_batch_command() {
    multi_project_runs(Availability::SkipIfUnavailable);
}

#[test]
#[ignore = "strict real-producer evidence: fails when the producer is unavailable"]
fn multi_project_checkouts_fall_back_to_the_batch_command_strict() {
    assert!(multi_project_runs(Availability::Required).is_some());
}
