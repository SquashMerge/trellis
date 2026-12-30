use super::detect::{
    Declared, DriverCheck, Environment, Exe, SitePackages, Unavailable, UnavailableKind,
    open_sha256, release_major, resolve, resolve_base, resolve_build_tool, resolve_rust_on,
    rustup_toolchain, select_jdk, site_packages,
};
use super::profiles::{Stub, Target};
use super::{ProducerName, TrustProfile};
use crate::scip_admission::{PinnedProducer, TargetPin};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

fn write_exe(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

const MACHO: [u8; 8] = [0xcf, 0xfa, 0xed, 0xfe, 0, 0, 0, 0];

fn declared(path: &str, home: &Path) -> Declared {
    Declared::new(&Environment {
        path: path.to_owned(),
        home: home.display().to_string(),
        ..Environment::default()
    })
    .unwrap()
}

fn pin(producer: ProducerName) -> PinnedProducer {
    Target::Real(producer).pin().unwrap()
}

/// `<dir>/bin/<package>` linked into `<dir>/lib/node_modules/@sourcegraph/<package>`.
fn npm(dir: &Path, package: &str, version: &str, manifest: bool) {
    let root = dir.join("lib/node_modules/@sourcegraph").join(package);
    write_exe(&root.join("dist/main.js"), b"//");
    if manifest {
        fs::write(
            root.join("package.json"),
            json!({"name": format!("@sourcegraph/{package}"), "version": version}).to_string(),
        )
        .unwrap();
    }
    fs::create_dir_all(dir.join("bin")).unwrap();
    std::os::unix::fs::symlink(root.join("dist/main.js"), dir.join("bin").join(package)).unwrap();
}

fn base(
    producer: ProducerName,
    declared: &Declared,
    executable: Option<&Path>,
) -> Result<super::detect::Resolution, Unavailable> {
    resolve_base(
        Target::Real(producer),
        &pin(producer),
        declared,
        executable,
        None,
    )
}

fn reason(result: Result<super::detect::Resolution, Unavailable>) -> String {
    result.unwrap_err().0
}

#[test]
fn npm_producer_verifies_package_version_and_prefers_adjacent_node() {
    let tmp = tempfile::tempdir().unwrap();
    let prefix = tmp.path().join("prefix");
    let pin = pin(ProducerName::ScipTypescript);
    npm(&prefix, "scip-typescript", &pin.version, true);
    write_exe(&prefix.join("bin/node"), &MACHO);
    let other = tmp.path().join("other");
    write_exe(&other.join("node"), &MACHO);
    let path = format!("{}:{}", other.display(), prefix.join("bin").display());
    let declared = declared(&path, tmp.path());
    let found = base(ProducerName::ScipTypescript, &declared, None).unwrap();
    assert_eq!(found.verification.method, "packageManifestVersion");
    assert_eq!(found.verification.observed, pin.version);
    assert!(found.launcher.ends_with("dist/main.js"));
    let node = found.node.unwrap();
    assert_eq!(node.dir, prefix.join("bin"));
    assert_eq!(node.sha256.len(), 64);
}

#[test]
fn npm_producer_falls_back_to_first_node_and_honors_executable() {
    let tmp = tempfile::tempdir().unwrap();
    let prefix = tmp.path().join("prefix");
    let pin = pin(ProducerName::ScipTypescript);
    npm(&prefix, "scip-typescript", &pin.version, true);
    let nodes = tmp.path().join("nodes");
    write_exe(&nodes.join("node"), &MACHO);
    let declared = declared(&nodes.display().to_string(), tmp.path());
    let main = prefix.join("lib/node_modules/@sourcegraph/scip-typescript/dist/main.js");
    let found = base(ProducerName::ScipTypescript, &declared, Some(&main)).unwrap();
    assert_eq!(found.node.unwrap().dir, nodes);
    assert!(
        reason(base(ProducerName::ScipTypescript, &declared, None)).contains("no scip-typescript")
    );
}

#[test]
fn npm_producer_refuses_wrong_version_shim_and_non_native_node() {
    let tmp = tempfile::tempdir().unwrap();
    let pin = pin(ProducerName::ScipTypescript);

    let old = tmp.path().join("old");
    npm(&old, "scip-typescript", "0.0.1", true);
    write_exe(&old.join("bin/node"), &MACHO);
    let found = base(
        ProducerName::ScipTypescript,
        &declared(&old.join("bin").display().to_string(), tmp.path()),
        None,
    );
    assert_eq!(
        reason(found),
        format!("version 0.0.1 != pinned {}", pin.version)
    );

    let shim = tmp.path().join("shim");
    npm(&shim, "scip-typescript", &pin.version, false);
    write_exe(&shim.join("bin/node"), &MACHO);
    let found = base(
        ProducerName::ScipTypescript,
        &declared(&shim.join("bin").display().to_string(), tmp.path()),
        None,
    );
    assert_eq!(
        reason(found),
        "launcher is not an npm package entry point (shim?)"
    );

    let script = tmp.path().join("script");
    npm(&script, "scip-typescript", &pin.version, true);
    write_exe(&script.join("bin/node"), b"#!/bin/sh\n");
    let found = base(
        ProducerName::ScipTypescript,
        &declared(&script.join("bin").display().to_string(), tmp.path()),
        None,
    );
    assert_eq!(reason(found), "node is not a native executable (shim?)");
}

/// The Pyrefly pin with its host-target entry naming `bytes`' hash, as a re-pin would record
/// it (#1506).
fn pyrefly_pin_for(bytes: &[u8]) -> PinnedProducer {
    let mut pin = pin(ProducerName::Pyrefly);
    let hash = hex::encode(Sha256::digest(bytes));
    pin.target_pins = vec![TargetPin {
        target: crate::scip_admission::host_target(),
        executable_hash: hash.clone(),
        version: pin.version.clone(),
    }];
    pin.executable_hash = hash;
    pin
}

/// #1506: Pyrefly is one executable on the declared PATH, verified by the host target's hash.
#[test]
fn pyrefly_verifies_the_host_targets_executable_hash() {
    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp.path().join("bin");
    let declared = declared(&bin.display().to_string(), tmp.path());
    let pin = pyrefly_pin_for(b"pyrefly bytes");
    let run = |pin: &PinnedProducer, executable: Option<&Path>| {
        resolve_base(
            Target::Real(ProducerName::Pyrefly),
            pin,
            &declared,
            executable,
            None,
        )
    };
    assert_eq!(
        run(&pin, None).unwrap_err(),
        Unavailable(
            "no pyrefly on the declared PATH".into(),
            super::detect::UnavailableKind::Missing
        )
    );
    write_exe(&bin.join("pyrefly"), b"pyrefly bytes");
    let found = run(&pin, None).unwrap();
    assert_eq!(found.verification.method, "executableSha256");
    assert_eq!(found.verification.observed, pin.executable_hash);
    assert_eq!(
        found.launcher,
        fs::canonicalize(bin.join("pyrefly")).unwrap()
    );
    assert!(found.node.is_none() && found.python3.is_none());
    // Another binary, or the right one under another name, is checked by its bytes.
    let other = tmp.path().join("elsewhere/pyrefly-renamed");
    write_exe(&other, b"pyrefly bytes");
    assert!(run(&pin, Some(&other)).is_ok());
    write_exe(&bin.join("pyrefly"), b"other bytes");
    assert!(reason(run(&pin, None)).starts_with("executable sha256 "));
    // A target with no pin is refused, whatever the binary.
    let mut unpinned = pin.clone();
    unpinned.target_pins.clear();
    assert_eq!(
        reason(run(&unpinned, None)),
        format!(
            "no pyrefly pin for target {}",
            crate::scip_admission::host_target()
        )
    );
}

#[test]
fn trusted_python_needs_a_declared_python3() {
    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp.path().join("bin");
    write_exe(&bin.join("pyrefly"), b"pyrefly bytes");
    let pin = pyrefly_pin_for(b"pyrefly bytes");
    let run = |trust, declared: &Declared| {
        resolve(
            Target::Real(ProducerName::Pyrefly),
            trust,
            &pin,
            declared,
            None,
            None,
        )
    };
    let without = declared(&bin.display().to_string(), tmp.path());
    let restricted = run(TrustProfile::Restricted, &without).unwrap();
    assert!(restricted.python3.is_none() && restricted.site_packages.is_none());
    assert_eq!(
        run(TrustProfile::Trusted, &without).unwrap_err().0,
        "no python3 on the declared PATH"
    );
    // A virtual environment's python3 on the declared PATH: its site-packages is named.
    let venv = tmp.path().join("checkout/.venv");
    write_exe(&venv.join("bin/python3"), b"#!/bin/sh\n");
    fs::write(venv.join("pyvenv.cfg"), "version_info = 3.12.4\n").unwrap();
    fs::create_dir_all(venv.join("lib/python3.12/site-packages")).unwrap();
    let path = format!("{}:{}", venv.join("bin").display(), bin.display());
    let found = run(TrustProfile::Trusted, &declared(&path, tmp.path())).unwrap();
    assert_eq!(found.python3.unwrap().dir, venv.join("bin"));
    assert_eq!(
        found.site_packages,
        Some(SitePackages {
            path: venv.join("lib/python3.12/site-packages"),
            python_version: "3.12".into(),
        })
    );
}

fn python3_at(path: &Path, dir: &Path) -> Exe {
    Exe {
        path: path.to_path_buf(),
        sha256: "ab".repeat(32),
        dir: dir.to_path_buf(),
    }
}

/// #1506: site-packages is read from the filesystem, never by running the interpreter.
#[test]
fn site_packages_of_a_venv_or_an_interpreters_prefix() {
    let tmp = tempfile::tempdir().unwrap();
    // A venv's python3 links outside it; the declared PATH directory finds the venv.
    let base = tmp.path().join("base");
    write_exe(&base.join("bin/python3.13"), b"#!/bin/sh\n");
    fs::create_dir_all(base.join("lib/python3.13/site-packages")).unwrap();
    let venv = tmp.path().join("venv");
    fs::create_dir_all(venv.join("bin")).unwrap();
    fs::write(venv.join("pyvenv.cfg"), "home = base\n").unwrap();
    fs::create_dir_all(venv.join("lib/python3.12/site-packages")).unwrap();
    let in_venv = python3_at(&base.join("bin/python3.13"), &venv.join("bin"));
    assert_eq!(
        site_packages(&in_venv).unwrap(),
        SitePackages {
            path: venv.join("lib/python3.12/site-packages"),
            python_version: "3.12".into(),
        }
    );
    // Not a venv: the canonical executable's prefix, at the version its name gives.
    fs::create_dir_all(base.join("lib/python3.12/site-packages")).unwrap();
    let plain = python3_at(&base.join("bin/python3.13"), &tmp.path().join("bin"));
    assert_eq!(
        site_packages(&plain).unwrap().path,
        base.join("lib/python3.13/site-packages")
    );
    // A name without the version: only one candidate decides.
    let unversioned = python3_at(&base.join("bin/python3"), &tmp.path().join("bin"));
    assert_eq!(site_packages(&unversioned), None);
    fs::remove_dir_all(base.join("lib/python3.12")).unwrap();
    assert_eq!(site_packages(&unversioned).unwrap().python_version, "3.13");
    // A venv with two candidates names none; so does one without site-packages.
    fs::create_dir_all(venv.join("lib/python3.11/site-packages")).unwrap();
    assert_eq!(site_packages(&in_venv), None);
    fs::remove_dir_all(venv.join("lib")).unwrap();
    assert_eq!(site_packages(&in_venv), None);
    // Directories that are not pythonX.Y are not candidates.
    fs::create_dir_all(venv.join("lib/python2.7/site-packages")).unwrap();
    fs::create_dir_all(venv.join("lib/pythonx/site-packages")).unwrap();
    assert_eq!(site_packages(&in_venv), None);
}

/// A JDK home at `dir` whose `release` names `version`.
fn jdk(dir: &Path, version: &str) -> PathBuf {
    write_exe(&dir.join("bin/java"), &MACHO);
    fs::write(
        dir.join("release"),
        format!("IMPLEMENTOR=\"Test\"\nJAVA_VERSION=\"{version}\"\n"),
    )
    .unwrap();
    fs::canonicalize(dir).unwrap()
}

#[test]
fn scip_java_verifies_the_executable_hash() {
    let tmp = tempfile::tempdir().unwrap();
    let launcher = tmp.path().join("bin/scip-java");
    write_exe(&launcher, b"launcher bytes");
    let home = jdk(&tmp.path().join("jdk"), "21.0.5");
    let path = format!(
        "{}:{}",
        launcher.parent().unwrap().display(),
        home.join("bin").display()
    );
    let declared = declared(&path, tmp.path());
    let mut pinned = pin(ProducerName::ScipJava);
    let target = Target::Real(ProducerName::ScipJava);

    let error = resolve_base(target, &pinned, &declared, None, None).unwrap_err();
    assert!(error.0.starts_with("executable sha256 "), "{error}");

    pinned.executable_hash = hex::encode(Sha256::digest(b"launcher bytes"));
    let found = resolve_base(target, &pinned, &declared, None, None).unwrap();
    assert_eq!(found.verification.method, "executableSha256");
    assert_eq!(found.java.as_ref().unwrap().dir, home.join("bin"));
    assert_eq!(found.java_home, Some(home));
}

/// #1510: with no JDK at `JAVA_HOME` or on the declared PATH, a verified scip-java is a typed
/// prerequisite failure. A `java` outside any JDK home, like macOS's `/usr/bin/java` stub, is
/// not a JDK.
#[test]
fn scip_java_without_a_jdk_is_a_typed_prerequisite_failure() {
    let tmp = tempfile::tempdir().unwrap();
    let launcher = tmp.path().join("bin/scip-java");
    write_exe(&launcher, b"launcher bytes");
    write_exe(&tmp.path().join("stub/java"), b"#!/bin/sh\n");
    let path = format!(
        "{}:{}",
        launcher.parent().unwrap().display(),
        tmp.path().join("stub").display()
    );
    let mut pinned = pin(ProducerName::ScipJava);
    pinned.executable_hash = hex::encode(Sha256::digest(b"launcher bytes"));
    let target = Target::Real(ProducerName::ScipJava);
    let error =
        resolve_base(target, &pinned, &declared(&path, tmp.path()), None, None).unwrap_err();
    assert_eq!(error.1, UnavailableKind::PrerequisiteMissing);
    assert_eq!(
        error.0,
        "no JDK: set JAVA_HOME or put a JDK's java on the declared PATH"
    );
    assert!(
        error
            .into_error()
            .to_string()
            .starts_with("producer_unavailable: no JDK")
    );
}

fn declared_with_java_home(path: &str, home: &Path, java_home: &Path) -> Declared {
    Declared::new(&Environment {
        path: path.to_owned(),
        home: home.display().to_string(),
        java_home: Some(java_home.display().to_string()),
        ..Environment::default()
    })
    .unwrap()
}

/// #1510: the configured `JAVA_HOME` wins over the PATH; a declared toolchain picks the first
/// JDK of its release, `JAVA_HOME` first; a toolchain no JDK has, or a `JAVA_HOME` that is not
/// a JDK, is a typed prerequisite failure.
#[test]
fn the_jdk_is_the_toolchain_s_then_java_home_then_the_path() {
    let tmp = tempfile::tempdir().unwrap();
    let jdk17 = jdk(&tmp.path().join("jdk17"), "17.0.12");
    let jdk21 = jdk(&tmp.path().join("jdk21"), "21.0.5");
    let jdk25 = jdk(&tmp.path().join("jdk25"), "25.0.3");
    let path = format!(
        "{}:{}",
        jdk21.join("bin").display(),
        jdk25.join("bin").display()
    );
    let on_path = declared(&path, tmp.path());
    assert_eq!(select_jdk(&on_path, None).unwrap().home, jdk21);
    assert_eq!(select_jdk(&on_path, Some(25)).unwrap().home, jdk25);
    assert_eq!(select_jdk(&on_path, Some(21)).unwrap().major, Some(21));

    let configured = declared_with_java_home(&path, tmp.path(), &jdk17);
    assert_eq!(select_jdk(&configured, None).unwrap().home, jdk17);
    assert_eq!(select_jdk(&configured, Some(25)).unwrap().home, jdk25);
    let error = select_jdk(&configured, Some(11)).unwrap_err();
    assert_eq!(error.1, UnavailableKind::PrerequisiteMissing);
    assert!(
        error.0.starts_with("no JDK 11, the Gradle toolchain"),
        "{error}"
    );

    let not_a_jdk = declared_with_java_home(&path, tmp.path(), tmp.path());
    let error = select_jdk(&not_a_jdk, None).unwrap_err();
    assert_eq!(error.1, UnavailableKind::PrerequisiteMissing);
    assert!(error.0.contains("is not a JDK"), "{error}");
}

#[test]
fn a_release_file_names_the_feature_release() {
    assert_eq!(release_major("JAVA_VERSION=\"21.0.5\"\n"), Some(21));
    assert_eq!(release_major("A=1\nJAVA_VERSION=\"25\"\n"), Some(25));
    assert_eq!(release_major("JAVA_VERSION=\"1.8.0_402\"\n"), Some(8));
    assert_eq!(release_major("JAVA_VERSION=\"26-ea\"\n"), Some(26));
    assert_eq!(release_major("IMPLEMENTOR=\"x\"\n"), None);
}

/// #1510: a trusted scip-java run without a wrapper takes `gradle` or `mvn` from the declared
/// PATH, recorded as a runtime executable; without one it is a typed prerequisite failure.
#[test]
fn a_build_tool_resolves_on_the_declared_path() {
    let tmp = tempfile::tempdir().unwrap();
    write_exe(&tmp.path().join("tools/gradle"), b"#!/bin/sh\n");
    let declared = declared(&tmp.path().join("tools").display().to_string(), tmp.path());
    let gradle = resolve_build_tool("gradle", &declared).unwrap();
    assert_eq!(gradle.name, "gradle");
    assert_eq!(gradle.exe.dir, tmp.path().join("tools"));
    let error = resolve_build_tool("mvn", &declared).unwrap_err();
    assert_eq!(error.1, UnavailableKind::PrerequisiteMissing);
    assert_eq!(
        error.0,
        "no mvn wrapper in the checkout and no mvn on the declared PATH"
    );
}

const LINUX: &str = "x86_64-unknown-linux-gnu";
const MAC: &str = "aarch64-apple-darwin";

/// A rust-analyzer pin whose table holds `pins`.
fn rust_pin(pins: &[(&str, &[u8])]) -> PinnedProducer {
    let mut pinned = pin(ProducerName::RustAnalyzer);
    pinned.target_pins = pins
        .iter()
        .map(|(target, bytes)| TargetPin {
            target: (*target).to_owned(),
            executable_hash: hex::encode(Sha256::digest(bytes)),
            version: pinned.version.clone(),
        })
        .collect();
    pinned
}

/// A declared environment with rustup, and the `rust-analyzer` of `target`'s 1.99.1 toolchain.
fn rust_toolchain(tmp: &Path, target: &str, bytes: &[u8]) -> Declared {
    let rustup_dir = tmp.join("cargo/bin");
    write_exe(&rustup_dir.join("rustup"), b"proxy");
    write_exe(
        &tmp.join(format!(
            "home/.rustup/toolchains/1.99.1-{target}/bin/rust-analyzer"
        )),
        bytes,
    );
    declared(&rustup_dir.display().to_string(), &tmp.join("home"))
}

#[test]
fn rust_analyzer_selects_the_pin_of_the_target() {
    let tmp = tempfile::tempdir().unwrap();
    let pinned = rust_pin(&[(MAC, b"mac analyzer"), (LINUX, b"linux analyzer")]);

    let declared = rust_toolchain(tmp.path(), LINUX, b"linux analyzer");
    let found = resolve_rust_on(LINUX, &pinned, &declared, None).unwrap();
    assert_eq!(
        found.verification.observed,
        hex::encode(Sha256::digest(b"linux analyzer"))
    );

    let declared = rust_toolchain(tmp.path(), MAC, b"mac analyzer");
    let found = resolve_rust_on(MAC, &pinned, &declared, None).unwrap();
    assert_eq!(
        found.verification.observed,
        hex::encode(Sha256::digest(b"mac analyzer"))
    );
}

#[test]
fn rust_analyzer_refuses_another_targets_binary() {
    let tmp = tempfile::tempdir().unwrap();
    let pinned = rust_pin(&[(MAC, b"mac analyzer"), (LINUX, b"linux analyzer")]);
    let declared = rust_toolchain(tmp.path(), LINUX, b"mac analyzer");
    let error = resolve_rust_on(LINUX, &pinned, &declared, None).unwrap_err();
    assert!(error.0.starts_with("executable sha256 "), "{error}");
}

#[test]
fn rust_analyzer_refuses_a_target_with_no_pin_by_name() {
    let tmp = tempfile::tempdir().unwrap();
    let pinned = rust_pin(&[(MAC, b"mac analyzer")]);
    // The binary is present and would match another target's pin: only the table decides.
    let declared = rust_toolchain(tmp.path(), LINUX, b"mac analyzer");
    let error = resolve_rust_on(LINUX, &pinned, &declared, None).unwrap_err();
    assert_eq!(
        error.into_error().to_string(),
        format!("producer_unavailable: no rust-analyzer pin for target {LINUX}")
    );
}

#[test]
fn rust_analyzer_hashes_the_real_binary_not_the_proxy() {
    let tmp = tempfile::tempdir().unwrap();
    let triple = crate::scip_admission::host_target();
    let mut pinned = rust_pin(&[(&triple, b"pinned analyzer")]);
    assert_eq!(rustup_toolchain(&pinned), "1.99.1");
    let rustup_dir = tmp.path().join("cargo/bin");
    write_exe(&rustup_dir.join("rustup"), b"proxy");
    let real = tmp.path().join(format!(
        "home/.rustup/toolchains/1.99.1-{triple}/bin/rust-analyzer"
    ));
    let declared = declared(&rustup_dir.display().to_string(), &tmp.path().join("home"));
    let target = Target::Real(ProducerName::RustAnalyzer);

    let error = resolve_base(target, &pinned, &declared, None, None).unwrap_err();
    assert!(error.0.starts_with("no rust-analyzer for host"), "{error}");

    write_exe(&real, b"analyzer");
    let error = resolve_base(target, &pinned, &declared, None, None).unwrap_err();
    assert!(error.0.starts_with("executable sha256 "));

    pinned = rust_pin(&[(&triple, b"analyzer")]);
    let found = resolve_base(target, &pinned, &declared, None, None).unwrap();
    assert_eq!(found.launcher, rustup_dir.join("rustup"));
    assert_eq!(found.rustup.unwrap().dir, rustup_dir);
}

/// Decision 0017 (as amended by #1399): rust-analyzer runs on the `rust-toolchain.toml`
/// toolchain, so a toolchain bump re-pins rust-analyzer in the same change.
#[test]
fn rust_analyzer_is_pinned_on_the_repository_toolchain() {
    let manifest: toml::Table = include_str!("../../rust-toolchain.toml").parse().unwrap();
    let channel = manifest["toolchain"]["channel"].as_str().unwrap();
    assert_eq!(
        rustup_toolchain(&pin(ProducerName::RustAnalyzer)),
        channel,
        "re-pin rust-analyzer in docs/semantic-evidence/hardware/mac-mini-m5-pro-v1.json \
         to the rust-toolchain.toml channel"
    );
}

/// #1399: the checked-in pin is the 1.99.1 binary, and a host with only a 1.98.1
/// rust-analyzer has none for it.
#[test]
fn the_rust_analyzer_pin_refuses_a_1_98_1_install() {
    let pinned = pin(ProducerName::RustAnalyzer);
    assert_eq!(rustup_toolchain(&pinned), "1.99.1");
    assert_eq!(
        pinned.target_hash(MAC),
        Some("c49b740c47bab39f8bb088737d5b53816909f503fd1dfecc3d4ebc6d815e9abf")
    );
    let tmp = tempfile::tempdir().unwrap();
    let rustup_dir = tmp.path().join("cargo/bin");
    write_exe(&rustup_dir.join("rustup"), b"proxy");
    write_exe(
        &tmp.path().join(format!(
            "home/.rustup/toolchains/1.98.1-{MAC}/bin/rust-analyzer"
        )),
        b"1.98.1 analyzer",
    );
    let declared = declared(&rustup_dir.display().to_string(), &tmp.path().join("home"));
    let error = resolve_rust_on(MAC, &pinned, &declared, None).unwrap_err();
    assert!(
        error.0.starts_with("no rust-analyzer for host") && error.0.contains("/1.99.1-"),
        "{error}"
    );
}

#[test]
fn stub_is_unavailable_unless_registered() {
    let tmp = tempfile::tempdir().unwrap();
    let declared = declared("/usr/bin", tmp.path());
    let pinned = Target::Stub.pin().unwrap();
    assert!(resolve_base(Target::Stub, &pinned, &declared, None, None).is_err());
    let exe = tmp.path().join("stub");
    write_exe(&exe, b"x");
    let stub = Stub {
        path: exe,
        args: vec![],
    };
    let found = resolve_base(Target::Stub, &pinned, &declared, None, Some(&stub)).unwrap();
    assert_eq!(found.verification.method, "testStub");
}

#[test]
fn environment_is_bounded_and_defaults_come_from_home() {
    let good = Environment {
        path: "/a:/b:relative::".into(),
        home: "/home/dev".into(),
        ..Environment::default()
    };
    let declared = Declared::new(&good).unwrap();
    assert_eq!(
        declared.path_dirs,
        [PathBuf::from("/a"), PathBuf::from("/b")]
    );
    assert_eq!(declared.rustup_home, Path::new("/home/dev/.rustup"));
    assert_eq!(declared.cargo_home, Path::new("/home/dev/.cargo"));
    let coursier = if cfg!(target_os = "macos") {
        "/home/dev/Library/Caches/Coursier/v1"
    } else {
        "/home/dev/.cache/coursier/v1"
    };
    assert_eq!(declared.coursier_cache, Path::new(coursier));
    // #1510: the Trellis-owned Gradle and Maven homes live beside the Coursier caches.
    let producers = if cfg!(target_os = "macos") {
        "/home/dev/Library/Caches/Trellis/producers"
    } else {
        "/home/dev/.cache/trellis/producers"
    };
    assert_eq!(declared.build_tool_home, Path::new(producers));
    assert_eq!(declared.java_home, None);

    let long = Environment {
        path: "/a:".repeat(129),
        ..good.clone()
    };
    assert!(long.validate().is_err());
    let huge = Environment {
        path: "/".repeat(8193),
        ..good.clone()
    };
    assert!(huge.validate().is_err());
    let relative_home = Environment {
        home: "home".into(),
        ..good.clone()
    };
    assert!(relative_home.validate().is_err());
    let relative_java_home = Environment {
        java_home: Some("jdk".into()),
        ..good.clone()
    };
    assert!(relative_java_home.validate().is_err());
    let relative_cache = Environment {
        cargo_home: Some("cargo".into()),
        ..good
    };
    assert!(relative_cache.validate().is_err());
}

/// The package root the resident driver loads from is the one holding `dist/src/main.js`, not
/// the published `dist/package.json` of the same name (#1417).
#[test]
fn the_scip_typescript_package_root_skips_the_dist_manifest() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp
        .path()
        .join("node_modules/@sourcegraph/scip-typescript");
    let manifest = r#"{"name":"@sourcegraph/scip-typescript","version":"0.4.0"}"#;
    std::fs::create_dir_all(root.join("dist/src")).unwrap();
    std::fs::write(root.join("dist/src/main.js"), "//").unwrap();
    std::fs::write(root.join("package.json"), manifest).unwrap();
    std::fs::write(root.join("dist/package.json"), manifest).unwrap();
    assert_eq!(
        super::detect::scip_typescript_package(&root.join("dist/src/main.js")),
        Some(root)
    );
}

/// TypeScript is found where Node finds it: in the package's own `node_modules` or beside the
/// package, where npm and pnpm put it. The nearest copy decides (#1978).
#[test]
fn the_producers_typescript_is_found_in_every_install_layout() {
    let temp = tempfile::tempdir().unwrap();
    let modules = temp.path().join("tools/node_modules");
    let package = modules.join("@sourcegraph/scip-typescript");
    let launcher = package.join("dist/src/main.js");
    std::fs::create_dir_all(package.join("dist/src")).unwrap();
    std::fs::write(&launcher, "//").unwrap();
    std::fs::write(
        package.join("package.json"),
        r#"{"name":"@sourcegraph/scip-typescript","version":"0.4.0"}"#,
    )
    .unwrap();
    let install = |dir: std::path::PathBuf, version: &str| {
        std::fs::create_dir_all(dir.join("lib")).unwrap();
        std::fs::write(dir.join("lib/typescript.js"), "//").unwrap();
        std::fs::write(
            dir.join("package.json"),
            format!(
                r#"{{"name":"typescript","version":"{version}","main":"./lib/typescript.js"}}"#
            ),
        )
        .unwrap();
    };
    let found = || super::detect::scip_typescript_compiler(&launcher);
    assert_eq!(found(), None);
    install(temp.path().join("node_modules/typescript"), "5.7.2");
    assert_eq!(found().as_deref(), Some("5.7.2"), "a folder further up");
    install(modules.join("typescript"), "5.9.3");
    assert_eq!(found().as_deref(), Some("5.9.3"), "beside the package");
    install(package.join("node_modules/typescript"), "5.8.3");
    assert_eq!(found().as_deref(), Some("5.8.3"), "inside the package");
    std::fs::remove_file(package.join("node_modules/typescript/package.json")).unwrap();
    assert_eq!(found(), None, "a broken nearer copy hides the outer ones");
}

/// #1834: the driver is hashed again only once its file changed, in place or by a rename.
#[test]
fn a_driver_check_hashes_an_unchanged_file_once() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("driver");
    let check = DriverCheck::default();
    let hashed = std::cell::Cell::new(0);
    let ask = || {
        check.sha256(&path, |file| {
            hashed.set(hashed.get() + 1);
            open_sha256(file)
        })
    };
    assert_eq!(ask(), None);
    fs::write(&path, "one").unwrap();
    let one = ask();
    assert!(one.is_some());
    assert_eq!(ask(), one);
    assert_eq!(hashed.get(), 1);
    let staged = folder.path().join("staged");
    fs::write(&staged, "two").unwrap();
    fs::rename(&staged, &path).unwrap();
    assert!(ask().is_some_and(|two| Some(two) != one));
    assert_eq!(hashed.get(), 2);
    fs::remove_file(&path).unwrap();
    assert_eq!(ask(), None);
}
