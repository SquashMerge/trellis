//! The isolated batch driver: installed, pinned producer only, without planning or admission.
//! Hosted tests skip only a genuinely absent producer; strict selectors require all evidence.

use crate::real::{self, Availability};
use serde_json::Value;
use std::{fs, path::PathBuf, process::Command};

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn run(mode: &str, availability: Availability) -> Option<Value> {
    // Resolve the declared environment before assigning the child's isolated HOME.
    let environment = real::real_producer_env();
    let path = environment
        .iter()
        .find(|(name, _)| name == "PATH")
        .map(|(_, value)| value)
        .expect("declared PATH");
    let dirs: Vec<_> = std::env::split_paths(path).collect();
    let launcher = dirs
        .iter()
        .map(|dir| dir.join("scip-typescript"))
        .find(|candidate| match fs::symlink_metadata(candidate) {
            Ok(_) => true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => panic!("inspect {}: {error}", candidate.display()),
        });
    let Some(launcher) = launcher else {
        assert_eq!(
            availability,
            Availability::SkipIfUnavailable,
            "producer_unavailable: no scip-typescript on the declared PATH"
        );
        println!("SKIP producer_unavailable: scip-typescript: no package on the declared PATH");
        return None;
    };
    let launcher = fs::canonicalize(launcher).expect("resolve installed scip-typescript launcher");
    let package = launcher
        .ancestors()
        .skip(1)
        .take(4)
        .find(|dir| dir.join("dist/src/main.js").is_file() && dir.join("package.json").is_file())
        .expect("installed scip-typescript package");
    let manifest: Value =
        serde_json::from_slice(&fs::read(package.join("package.json")).unwrap()).unwrap();
    assert_eq!(manifest["name"], "@sourcegraph/scip-typescript");
    assert_eq!(manifest["version"], "0.4.0", "wrong installed producer");
    assert_eq!(launcher, package.join("dist/src/main.js"));
    let node = dirs
        .iter()
        .map(|dir| dir.join("node"))
        .find(|candidate| candidate.is_file())
        .map(|node| fs::canonicalize(node).expect("resolve installed Node"))
        .expect("Node is required beside an installed producer");
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path().join("home");
    fs::create_dir(&home).unwrap();
    let result_file = scratch.path().join("result.json");
    let mut command = Command::new(node);
    command
        .arg(repo().join("tests/producer/package_projects_raw.cjs"))
        .arg(mode)
        .arg(&launcher)
        .arg(repo().join("src/producer/drivers/scip-typescript-packages.cjs"))
        .arg(repo().join("tests/fixtures/scip-typescript-packages/contract"))
        .arg(scratch.path())
        .arg(&result_file)
        .current_dir(repo())
        .envs(environment)
        .env("HOME", &home);
    for name in [
        "TRELLIS_SEARCH_MODEL",
        "TRELLIS_SEARCH_BACKEND",
        "TRELLIS_INDEX_DIAGNOSTICS",
    ] {
        command.env_remove(name);
    }
    let output = command
        .output()
        .expect("execute raw package-project harness");
    println!("{}", String::from_utf8_lossy(&output.stdout));
    assert!(
        output.status.success(),
        "raw harness failed ({:?}):\n{}\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    let result: Value = serde_json::from_slice(&fs::read(result_file).unwrap()).unwrap();
    assert_eq!(result["producer"], "0.4.0");
    assert_eq!(result["typescript"], "5.9.3");
    assert_eq!(result["failed"], 0, "{result}");
    assert_eq!(result["skipped"], 0, "{result}");
    if mode == "ported" {
        assert_eq!(result["executed"], 85, "{result}");
        let ids: Vec<_> = (1..=85).map(|id| format!("{id:02}")).collect();
        assert_eq!(result["ids"], serde_json::json!(ids), "{result}");
    } else {
        assert_eq!(mode, "c22");
        assert!(
            result["executed"].as_u64().unwrap() > 0,
            "no C22 protocol assertions executed"
        );
    }
    Some(result)
}

#[test]
fn ported_driver_cases() {
    run("ported", Availability::SkipIfUnavailable);
}

#[test]
#[ignore = "strict real-producer evidence: requires scip-typescript 0.4.0 and TypeScript 5.9.3"]
fn ported_driver_cases_strict() {
    assert!(run("ported", Availability::Required).is_some());
}

#[test]
fn c22_v1_table_report_and_fatal_write_protocol() {
    run("c22", Availability::SkipIfUnavailable);
}

#[test]
#[ignore = "strict real-producer evidence: requires scip-typescript 0.4.0 and TypeScript 5.9.3"]
fn c22_v1_table_report_and_fatal_write_protocol_strict() {
    assert!(run("c22", Availability::Required).is_some());
}
