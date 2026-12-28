//! Computes the native extractor's build-time producer hash (Decision 0005,
//! 2026-10 amendment) and exposes it as `TRELLIS_EXTRACTOR_HASH`. An ordinary
//! rebuild whose hash is unchanged keeps the selected head's validated facts;
//! any change to a listed module or crate forces full re-extraction.
include!("build/extractor_inputs.rs");
include!("build/semantic_join_inputs.rs");

fn main() {
    build_identity();
    let read = |path: &str| {
        println!("cargo:rerun-if-changed={path}");
        std::fs::read(path).unwrap_or_else(|error| panic!("read {path}: {error}"))
    };
    let test_support = std::env::var_os("CARGO_FEATURE_TEST_SUPPORT").is_some();
    let modules: Vec<(&str, Vec<u8>)> = extraction_modules(test_support)
        .map(|path| (path, read(path)))
        .collect();
    let modules: Vec<(&str, &[u8])> = modules
        .iter()
        .map(|(path, bytes)| (*path, bytes.as_slice()))
        .collect();
    let manifest = String::from_utf8(read("Cargo.toml")).expect("Cargo.toml is UTF-8");
    let lock = String::from_utf8(read("Cargo.lock")).expect("Cargo.lock is UTF-8");
    println!("cargo:rerun-if-changed=build/extractor_inputs.rs");
    println!("cargo:rerun-if-changed=build.rs");
    println!(
        "cargo:rustc-env=TRELLIS_EXTRACTOR_HASH={}",
        extractor_hash(&modules, &manifest, &lock, test_support)
    );
    semantic_join_inputs();
    resident_driver();
    package_projects_driver();
    native_driver_source(
        "drivers/rust-analyzer",
        "ide-compute-only.patch",
        "TRELLIS_RA_DRIVER_SOURCE_SHA256",
    );
    native_driver_source(
        "drivers/pyrefly",
        "pyrefly-driver.patch",
        "TRELLIS_PYREFLY_DRIVER_SOURCE_SHA256",
    );
    java_driver_source();
}

/// The SHA-256 of the resident scip-java driver (#1547), as `TRELLIS_JAVA_DRIVER_SHA256`: its
/// module and its Gradle init script, each as its path, a NUL, its length and its bytes, in
/// this order. It is the driver's identity in a resident server's key, its ready line, a
/// resident batch's `generation.runtime` and the pin's qualified delta mode, so a driver change
/// ships only with a new harness record.
fn java_driver_source() {
    use sha2::{Digest, Sha256};
    let files = [
        "src/producer/java_driver.rs",
        "src/producer/drivers/scip-java-resident-init.gradle",
    ];
    let mut hash = Sha256::new();
    for file in files {
        hash_driver_file(&mut hash, file);
    }
    let hex: String = hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    println!("cargo:rustc-env=TRELLIS_JAVA_DRIVER_SHA256={hex}");
}

/// Add `file` to a driver hash as its path, a NUL, its length and its bytes, and name it with
/// `rerun-if-changed`. A file that is not there, such as a lockfile or patch in a producer's
/// worktree, which holds only what Trellis captures (#1651), is hashed as its path, a NUL and
/// `u64::MAX`, a length no file has, with a warning: the script still succeeds and records its
/// `rerun-if-changed` paths, and the hash names no driver a pin qualifies.
fn hash_driver_file(hash: &mut sha2::Sha256, file: &str) {
    use sha2::Digest;
    println!("cargo:rerun-if-changed={file}");
    hash.update(file.as_bytes());
    hash.update([0]);
    match std::fs::read(file) {
        Ok(bytes) => {
            hash.update((bytes.len() as u64).to_le_bytes());
            hash.update(&bytes);
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            println!("cargo:warning={file} is missing: the driver hash names no qualified driver");
            hash.update(u64::MAX.to_le_bytes());
        }
        Err(error) => panic!("read {file}: {error}"),
    }
}

/// The SHA-256 of a released native resident driver's sources, as `env`: its manifest,
/// lockfile, engine patch and every source file, each as its path, a NUL, its length and its
/// bytes, in path order. A pin's delta mode for the driver names it, so a driver change ships
/// only with a new harness record: rust-analyzer's (#1419) and Pyrefly's (#1508).
fn native_driver_source(root: &str, patch: &str, env: &str) {
    use sha2::{Digest, Sha256};
    let mut files = vec![
        format!("{root}/Cargo.toml"),
        format!("{root}/Cargo.lock"),
        format!("{root}/{patch}"),
    ];
    let mut sources: Vec<String> = std::fs::read_dir(format!("{root}/src"))
        .unwrap_or_else(|error| panic!("read {root}/src: {error}"))
        .map(|entry| entry.expect("driver source entry").path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "rs"))
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    sources.sort();
    files.extend(sources);
    println!("cargo:rerun-if-changed={root}/src");
    let mut hash = Sha256::new();
    for file in &files {
        hash_driver_file(&mut hash, file);
    }
    let hex: String = hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    println!("cargo:rustc-env={env}={hex}");
}

/// The resident scip-typescript driver Trellis writes into a server's directory (#1417): its
/// SHA-256, as `TRELLIS_TS_DRIVER_SHA256`, is the driver entry of a resident batch's
/// `generation.runtime`, the hash the driver must report in its ready line, and the hash a pin's
/// qualified `deltaMode` names.
fn resident_driver() {
    use sha2::{Digest, Sha256};
    const DRIVER: &str = "src/producer/drivers/scip-typescript-resident.cjs";
    println!("cargo:rerun-if-changed={DRIVER}");
    let bytes = std::fs::read(DRIVER).unwrap_or_else(|error| panic!("read {DRIVER}: {error}"));
    let hex: String = Sha256::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    println!("cargo:rustc-env=TRELLIS_TS_DRIVER_SHA256={hex}");
}

/// The batch package-projects driver's bytes are part of the full producer plan, independently
/// of the resident driver's qualified identity and the approval template.
fn package_projects_driver() {
    use sha2::{Digest, Sha256};
    const DRIVER: &str = "src/producer/drivers/scip-typescript-packages.cjs";
    println!("cargo:rerun-if-changed={DRIVER}");
    let bytes = std::fs::read(DRIVER).unwrap_or_else(|error| panic!("read {DRIVER}: {error}"));
    let hex: String = Sha256::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    println!("cargo:rustc-env=TRELLIS_TS_PACKAGES_DRIVER_SHA256={hex}");
}

/// Hashes the semantic join's inputs into `TRELLIS_SEMANTIC_JOIN_INPUTS_HASH` (Decision 0021
/// D4, owner ruling 2026-11-09), which keys every stored semantic payload.
fn semantic_join_inputs() {
    let files: Vec<(String, Vec<u8>)> = join_modules(std::path::Path::new("."))
        .into_iter()
        .map(|path| {
            println!("cargo:rerun-if-changed={path}");
            let bytes = std::fs::read(&path).unwrap_or_else(|error| panic!("read {path}: {error}"));
            (path, bytes)
        })
        .collect();
    let modules: Vec<(&str, &[u8])> = files
        .iter()
        .map(|(path, bytes)| (path.as_str(), bytes.as_slice()))
        .collect();
    for dir in JOIN_MODULES.iter().filter_map(|e| e.strip_suffix("/**")) {
        println!("cargo:rerun-if-changed={dir}");
    }
    println!("cargo:rerun-if-changed=build/semantic_join_inputs.rs");
    println!(
        "cargo:rustc-env=TRELLIS_SEMANTIC_JOIN_INPUTS_HASH={}",
        join_inputs_hash(&modules)
    );
}

/// Build metadata is independent of the extractor and never enters index identity.
fn build_identity() {
    use std::{env, process::Command};

    println!("cargo:rerun-if-env-changed=TRELLIS_BUILD_COMMIT");
    let commit = match env::var("TRELLIS_BUILD_COMMIT") {
        Ok(commit) => {
            assert!(
                !commit.trim().is_empty(),
                "TRELLIS_BUILD_COMMIT must not be empty"
            );
            commit
        }
        Err(env::VarError::NotPresent) => "dev".into(),
        Err(error) => panic!("TRELLIS_BUILD_COMMIT: {error}"),
    };
    let mut features: Vec<_> = env::vars()
        .filter_map(|(key, _)| {
            key.strip_prefix("CARGO_FEATURE_")
                .map(|feature| feature.to_ascii_lowercase().replace('_', "-"))
        })
        .collect();
    features.sort();
    let rustc = Command::new(env::var_os("RUSTC").expect("Cargo provides RUSTC"))
        .arg("--version")
        .output()
        .expect("read rustc version");
    assert!(rustc.status.success(), "rustc --version failed");
    let toolchain = String::from_utf8(rustc.stdout).expect("rustc version is UTF-8");
    println!("cargo:rustc-env=TRELLIS_BUILD_COMMIT={commit}");
    println!(
        "cargo:rustc-env=TRELLIS_BUILD_TARGET={}",
        env::var("TARGET").expect("Cargo provides TARGET")
    );
    println!(
        "cargo:rustc-env=TRELLIS_BUILD_FEATURES={}",
        features.join(",")
    );
    println!(
        "cargo:rustc-env=TRELLIS_BUILD_TOOLCHAIN={}",
        toolchain.trim()
    );
}
