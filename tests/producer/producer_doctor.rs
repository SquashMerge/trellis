//! `trellis producer doctor` and `trellis producer install` (#880) through the real CLI.
//!
//! Every producer, runtime and package manager here is a fake on an isolated `PATH`, under a
//! temporary `HOME`; no test runs a real package manager, rustup or curl.
use serde_json::{Value, json};
use sha2::Digest;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};
use trellis::producer::{ProducerName, doctor, install};

/// A Mach-O header: resolution accepts it as a native `node`, but it cannot report a version.
const MACHO: [u8; 8] = [0xcf, 0xfa, 0xed, 0xfe, 0, 0, 0, 0];
const TS_INSTALL: &str = "npm install -g @sourcegraph/scip-typescript@0.4.0";

fn write_exe(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// A host with nothing installed: an empty declared `PATH` directory, a temporary `HOME` and
/// a checkout holding the given sources.
struct Host {
    dir: tempfile::TempDir,
}

impl Host {
    fn new(sources: &[&str]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let host = Self { dir };
        fs::create_dir_all(host.bin()).unwrap();
        fs::create_dir_all(host.home()).unwrap();
        fs::create_dir_all(host.checkout().join(".git")).unwrap();
        for source in sources {
            let path = host.checkout().join(source);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "\n").unwrap();
        }
        host
    }

    fn root(&self) -> PathBuf {
        fs::canonicalize(self.dir.path()).unwrap()
    }
    fn bin(&self) -> PathBuf {
        self.root().join("prefix/bin")
    }
    fn home(&self) -> PathBuf {
        self.root().join("home")
    }
    fn checkout(&self) -> PathBuf {
        self.root().join("checkout")
    }
    fn record(&self) -> PathBuf {
        self.root().join("record")
    }

    /// `prefix/bin/<package>` linked into the npm global package at `version`.
    fn npm_package(&self, package: &str, version: &str) {
        let root = self
            .root()
            .join("prefix/lib/node_modules/@sourcegraph")
            .join(package);
        write_exe(&root.join("dist/src/main.js"), b"//");
        // The modules the resident driver loads (#1417).
        for module in [
            "FileIndexer",
            "Packages",
            "Input",
            "scip",
            "parseHumanByteSizeIntoNumber",
        ] {
            fs::write(root.join(format!("dist/src/{module}.js")), b"//").unwrap();
        }
        fs::create_dir_all(root.join("node_modules/typescript")).unwrap();
        fs::write(root.join("node_modules/typescript/package.json"), b"{}").unwrap();
        fs::write(
            root.join("package.json"),
            json!({"name": format!("@sourcegraph/{package}"), "version": version}).to_string(),
        )
        .unwrap();
        std::os::unix::fs::symlink(root.join("dist/src/main.js"), self.bin().join(package))
            .unwrap();
    }

    fn node(&self) {
        write_exe(&self.bin().join("node"), &MACHO);
    }

    /// A fake tool that appends its argv, one per line, then `--`, to the record file, and
    /// then runs `then`.
    fn recording_tool(&self, name: &str, then: &str) {
        let script = format!(
            "#!/bin/sh\nfor a in \"$@\"; do printf '%s\\n' \"$a\" >> '{record}'; done\n\
             printf '%s RUSTUP_AUTO_INSTALL=%s\\n' '--' \"$RUSTUP_AUTO_INSTALL\" >> '{record}'\n{then}\n",
            record = self.record().display()
        );
        write_exe(&self.bin().join(name), script.as_bytes());
    }

    fn recorded(&self) -> Option<String> {
        fs::read_to_string(self.record()).ok()
    }

    fn cli(&self, args: &[&str]) -> Output {
        self.cli_with(args, &self.bin().display().to_string(), true)
    }

    /// The CLI with `path` as `PATH`, and with or without `HOME`.
    fn cli_with(&self, args: &[&str], path: &str, home: bool) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_trellis"));
        command
            .args(args)
            .env_clear()
            .env("PATH", path)
            .current_dir(self.checkout())
            .stdin(Stdio::null());
        if home {
            command.env("HOME", self.home());
        }
        command.output().unwrap()
    }

    /// A shell snippet that installs the pinned scip-typescript package where resolution
    /// looks for it, as `npm install -g` would.
    fn ts_package_install(&self) -> String {
        let package = self
            .root()
            .join("prefix/lib/node_modules/@sourcegraph/scip-typescript");
        format!(
            "/bin/mkdir -p '{package}/dist/src' '{package}/node_modules/typescript' && \
             printf '//' > '{package}/dist/src/main.js' && \
             for m in FileIndexer Packages Input scip parseHumanByteSizeIntoNumber; do printf '//' > '{package}/dist/src/'$m'.js'; done && \
             printf '{{}}' > '{package}/node_modules/typescript/package.json' && \
             /bin/chmod 755 '{package}/dist/src/main.js' && \
             printf '%s' '{manifest}' > '{package}/package.json' && \
             /bin/ln -s '{package}/dist/src/main.js' '{bin}/scip-typescript'",
            package = package.display(),
            manifest = json!({"name": "@sourcegraph/scip-typescript", "version": "0.4.0"}),
            bin = self.bin().display(),
        )
    }

    /// A JDK home on the declared `PATH` (#1510): `release` and an executable `bin/java`.
    fn jdk(&self) -> PathBuf {
        let home = self.root().join("jdk");
        write_exe(&home.join("bin/java"), &MACHO);
        fs::write(home.join("release"), "JAVA_VERSION=\"21.0.5\"\n").unwrap();
        std::os::unix::fs::symlink(home.join("bin/java"), self.bin().join("java")).unwrap();
        home
    }

    fn doctor(&self) -> Value {
        let output = self.cli(&["producer", "doctor", "--json"]);
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    }
}

fn entry<'a>(report: &'a Value, name: &str) -> &'a Value {
    report["producers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == name)
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn pinned_install_commands_come_from_the_profile_pins() {
    let command = |producer| {
        doctor::pinned_install(producer, Path::new("/home/u"))
            .unwrap()
            .display()
    };
    assert_eq!(command(ProducerName::ScipTypescript), TS_INSTALL);
    // #1506: Pyrefly's host-target release binary, checked against that target's pin.
    let pin = trellis::scip_admission::pinned_producer_by_id("pyrefly").unwrap();
    assert_eq!(
        command(ProducerName::Pyrefly),
        format!(
            "curl https://github.com/pyrefly-org/pyrefly/releases/download/1.6.0-dev.2/pyrefly-{}.tar.gz, \
             then install its pyrefly at /home/u/.local/bin/pyrefly once its sha256 is {}",
            pyrefly_asset(),
            pin.executable_hash
        )
    );
    assert_eq!(
        command(ProducerName::ScipJava),
        "curl https://github.com/scip-code/scip-java/releases/download/v0.14.2/scip-java-v0.14.2, \
         then install it at /home/u/.local/bin/scip-java once its sha256 is \
         6620a8f2af822ccfa23fbf8a852560edd05c3834dc8cf779ca507abce71586dc"
    );
    // #1510: the command comes from the pinned URL, whatever version text the pin records.
    let Some(doctor::InstallCommand::Download(download)) =
        doctor::pinned_install(ProducerName::ScipJava, Path::new("/home/u"))
    else {
        panic!("scip-java installs a download");
    };
    assert_eq!(
        download.destination,
        Path::new("/home/u/.local/bin/scip-java")
    );
    assert_eq!(
        trellis::producer::profiles::Target::Real(ProducerName::ScipJava)
            .pin()
            .unwrap()
            .version,
        "0.0.0-SNAPSHOT"
    );
    assert_eq!(
        command(ProducerName::RustAnalyzer),
        "rustup component add rust-analyzer --toolchain 1.99.1"
    );
}

#[test]
fn nothing_installed_lists_every_relevant_producer_missing_with_its_command() {
    let host = Host::new(&["src/a.ts", "b.py", "C.java", "lib.rs"]);
    let output = host.cli(&["producer", "doctor"]);
    assert!(output.status.success(), "{output:?}");
    let stdout = text(&output.stdout);
    assert!(stdout.contains("native (syntax) evidence only"), "{stdout}");
    assert!(
        stdout.contains(&format!("install: {TS_INSTALL}")),
        "{stdout}"
    );

    let report = host.doctor();
    assert_eq!(
        report["languages"],
        json!(["java", "python", "rust", "typescript"])
    );
    for producer in ProducerName::ALL {
        let entry = entry(&report, producer.as_str());
        assert_eq!(entry["relevant"], true, "{entry}");
        assert_eq!(entry["state"], "missing", "{entry}");
        assert_eq!(
            entry["installCommand"],
            doctor::pinned_install(producer, &host.home())
                .unwrap()
                .display(),
            "{entry}"
        );
    }
    assert_eq!(entry(&report, "rust-analyzer")["trustProfile"], "trusted");
    assert_eq!(entry(&report, "scip-java")["trustProfile"], "restricted");
}

#[test]
fn only_the_checkouts_languages_are_relevant() {
    let host = Host::new(&["src/a.ts"]);
    let report = host.doctor();
    assert_eq!(report["languages"], json!(["typescript"]));
    assert_eq!(entry(&report, "scip-typescript")["relevant"], true);
    for other in ["pyrefly", "scip-java", "rust-analyzer"] {
        assert_eq!(entry(&report, other)["relevant"], false, "{other}");
    }
    let stdout = text(&host.cli(&["producer", "doctor"]).stdout);
    assert!(
        stdout.contains("Not needed for this checkout: scip-java, pyrefly, rust-analyzer"),
        "{stdout}"
    );
    assert!(!stdout.contains("pyrefly (python"), "{stdout}");
}

#[test]
fn a_pinned_package_is_ready_and_needs_no_command() {
    let host = Host::new(&["a.ts"]);
    host.npm_package("scip-typescript", "0.4.0");
    host.node();
    let report = host.doctor();
    let entry = entry(&report, "scip-typescript");
    assert_eq!(entry["state"], "ready", "{entry}");
    assert_eq!(entry["installCommand"], Value::Null);
    assert_eq!(entry["reason"], Value::Null);
}

/// The native fake can answer --version or stand in for the checker. An earlier Node on PATH
/// must not be probed when resolution prefers the one beside the npm launcher.
#[cfg(feature = "test-support")]
#[test]
fn typescript_node_preflight_matches_doctor_and_checks_before_launch() {
    use crate::semantic_batch_support::{BatchFixture, edit_scip};
    use crate::support::{start_checkout, stub_path, write_mode};

    let host = Host::new(&[]);
    host.npm_package("scip-typescript", "0.4.0");
    let preferred = host.bin().join("node");
    fs::copy(stub_path(), &preferred).unwrap();
    let first = host.root().join("first-on-path");
    let wrong_probe = first.join("probed");
    fs::create_dir(&first).unwrap();
    fs::hard_link(&preferred, first.join("node")).unwrap();
    write_mode(
        &first,
        "node.version.json",
        &json!({"stdoutText": "v22.0.0\n", "marker": wrong_probe}),
    );
    let path = format!("{}:{}:/usr/bin:/bin", first.display(), host.bin().display());

    let checker_mode = host.root().join("checker.json");
    let checkout = start_checkout(
        |root| {
            fs::create_dir(root.join(".git")).unwrap();
            fs::write(root.join("a.ts"), "export const a = 1;\n").unwrap();
        },
        &[(
            "TRELLIS_TEST_PACKAGE_PROCESS".into(),
            checker_mode.display().to_string(),
        )],
    );
    let fixture =
        BatchFixture::from_published(&crate::producer_pickup::index_db(&checkout), &checkout.root)
            .reference("scip-typescript");
    let artifact = host.root().join("index.scip");
    fs::write(
        &artifact,
        edit_scip(
            &fixture.scip_bytes("typescript", &fixture.paths("typescript")),
            |index| index.metadata.as_mut().unwrap().project_root.clear(),
        ),
    )
    .unwrap();

    let cli = |args: &[&str]| {
        checkout
            .cli()
            .env("PATH", &path)
            .current_dir(&checkout.root)
            .arg("producer")
            .args(args)
            .output()
            .unwrap()
    };
    let probe_marker = host.root().join("probe");
    let checker_marker = host.root().join("checker");
    let attempt = |mut probe: Value, emit| {
        probe["marker"] = json!(probe_marker);
        write_mode(&host.bin(), "node.version.json", &probe);
        let checker = if emit {
            json!({"marker": checker_marker, "emit": artifact})
        } else {
            json!({"marker": checker_marker, "exit": 23})
        };
        write_mode(&host.root(), "checker.json", &checker);
        let plan = crate::child::cli_json(
            &cli(&["plan", "--producer", "scip-typescript"]),
            "TypeScript plan",
        );
        assert_eq!(plan["command"]["argv"][0], preferred.to_str().unwrap());
        assert!(!probe_marker.exists(), "planning must not run Node");

        let report = crate::child::cli_json(&cli(&["doctor", "--json"]), "producer doctor");
        let warning = entry(&report, "scip-typescript")["buildWarning"].clone();
        assert!(text(&fs::read(&probe_marker).unwrap()).ends_with(" --version\n"));
        fs::remove_file(&probe_marker).unwrap();
        let output = cli(&[
            "run",
            "--producer",
            "scip-typescript",
            "--plan-sha256",
            plan["planSha256"].as_str().unwrap(),
        ]);
        let reply: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|_| {
            panic!(
                "{}",
                crate::child::failure("TypeScript run", &output, Some(&checkout.daemon_stderr()))
            )
        });
        assert!(text(&fs::read(&probe_marker).unwrap()).ends_with(" --version\n"));
        fs::remove_file(&probe_marker).unwrap();
        assert!(!wrong_probe.exists(), "the earlier Node must not be probed");
        let launched = checker_marker.exists();
        if launched {
            fs::remove_file(&checker_marker).unwrap();
        }
        (warning, output, reply, launched)
    };

    for version in ["v16.20.2", "v18.13.0", "v19.3.0"] {
        let (warning, output, reply, launched) =
            attempt(json!({"stdoutText": format!("{version}\n")}), false);
        assert!(!launched, "{version}: {reply}");
        assert!(!output.status.success(), "{version}: {reply}");
        assert_eq!(reply["state"], "failed", "{reply}");
        assert_eq!(reply["outcome"], "producer_failed", "{reply}");
        assert_eq!(warning["code"], "producer_failed", "{warning}");
        let message = warning["message"].as_str().unwrap();
        assert!(message.contains(version), "{message}");
        assert!(message.contains("18.14.0"), "{message}");
        assert!(message.contains("19.4.0"), "{message}");
        assert_eq!(reply["errorCode"], format!("producer_failed: {message}"));
        assert!(text(&output.stderr).contains(message));
    }

    let (warning, output, reply, launched) = attempt(json!({"stdoutText": "v18.14.0\n"}), true);
    assert!(launched, "{reply}");
    assert!(output.status.success(), "{output:?}");
    assert_eq!(reply["outcome"], "imported", "{reply}");
    assert_eq!(warning, Value::Null);

    for probe in [
        json!({"stdoutText": "v19.4.0\n"}),
        json!({"stdoutText": "unknown\n"}),
        json!({"stdoutText": "v16.20.2\n", "exit": 2}),
        json!({"stdoutText": "v16.20.2\n", "sleep": true}),
    ] {
        let (warning, _, reply, launched) = attempt(probe.clone(), false);
        assert!(launched, "{probe}: {reply}");
        assert_eq!(reply["diagnostics"]["exit"]["code"], 23, "{probe}: {reply}");
        assert_eq!(warning, Value::Null, "{probe}");
    }
}

/// The resident driver loads the pinned package's own modules (#1417): a package without one
/// of them is not ready.
#[test]
fn a_package_without_a_driver_module_is_prerequisite_missing() {
    let host = Host::new(&["a.ts"]);
    host.npm_package("scip-typescript", "0.4.0");
    host.node();
    fs::remove_file(
        host.root()
            .join("prefix/lib/node_modules/@sourcegraph/scip-typescript/dist/src/FileIndexer.js"),
    )
    .unwrap();
    let report = host.doctor();
    let entry = entry(&report, "scip-typescript");
    assert_eq!(entry["state"], "prerequisiteMissing", "{entry}");
    assert_eq!(
        entry["reason"],
        "the pinned package lacks dist/src/FileIndexer.js"
    );
    let driver = entry["prerequisites"]
        .as_array()
        .unwrap()
        .iter()
        .find(|need| need["name"] == "scip-typescript resident driver modules")
        .unwrap();
    assert_eq!(driver["neededFor"], json!(["residentRun"]));
}

#[test]
fn another_version_is_wrong_version_with_both_versions() {
    let host = Host::new(&["a.ts"]);
    host.npm_package("scip-typescript", "0.3.9");
    host.node();
    let report = host.doctor();
    let entry = entry(&report, "scip-typescript");
    assert_eq!(entry["state"], "wrongVersion", "{entry}");
    assert_eq!(entry["found"], "0.3.9");
    assert_eq!(entry["pinned"], "0.4.0");
    let stdout = text(&host.cli(&["producer", "doctor"]).stdout);
    assert!(
        stdout.contains("wrongVersion (found 0.3.9, pinned 0.4.0)"),
        "{stdout}"
    );
}

/// The release asset of the host target (#1506).
fn pyrefly_asset() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "macos-arm64",
        ("macos", _) => "macos-x86_64",
        (_, "aarch64") => "linux-arm64",
        _ => "linux-x86_64",
    }
}

/// #1506: Pyrefly needs no runtime, so a missing or unpinned binary is all doctor reports; its
/// install needs `curl`, `tar` and the `gzip` GNU tar runs.
#[test]
fn pyrefly_is_missing_or_unverifiable_and_installs_with_curl_and_tar() {
    let host = Host::new(&["a.py"]);
    let report = host.doctor();
    let py = entry(&report, "pyrefly");
    assert_eq!(py["state"], "missing", "{py}");
    assert_eq!(py["reason"], "no pyrefly on the declared PATH");
    assert_eq!(py["languages"], json!(["python"]));
    assert_eq!(py["trustProfile"], "restricted");
    let needs: Vec<(&str, &Value)> = py["prerequisites"]
        .as_array()
        .unwrap()
        .iter()
        .map(|need| (need["name"].as_str().unwrap(), &need["neededFor"]))
        .collect();
    assert_eq!(
        needs,
        [
            ("curl", &json!(["install"])),
            ("tar", &json!(["install"])),
            ("gzip", &json!(["install"])),
            // Its resident driver (#1508), which only resident deltas need.
            ("pyrefly resident driver", &json!(["residentDelta"]))
        ]
    );
    // A binary that is not the pinned one.
    write_exe(&host.bin().join("pyrefly"), b"#!/bin/sh\n");
    let report = host.doctor();
    let py = entry(&report, "pyrefly");
    assert_eq!(py["state"], "unverifiable", "{py}");
    assert!(
        py["reason"]
            .as_str()
            .unwrap()
            .starts_with("executable sha256"),
        "{py}"
    );
}

/// #1506: `producer install pyrefly` fetches the pinned release with `curl`, and installs
/// nothing when its binary is not the pin.
#[test]
fn install_pyrefly_installs_nothing_that_is_not_the_pin() {
    let host = Host::new(&["a.py"]);
    // No curl: refused before anything runs.
    let output = host.cli(&["producer", "install", "pyrefly", "--yes"]);
    assert!(!output.status.success(), "{output:?}");
    assert!(
        text(&output.stderr).contains("prerequisite_missing: curl"),
        "{output:?}"
    );
    // A release archive whose pyrefly is not the pinned binary.
    let content = host.root().join("content");
    fs::create_dir_all(&content).unwrap();
    fs::write(content.join("pyrefly"), b"not the pinned pyrefly").unwrap();
    let archive = host.root().join("release.tar.gz");
    let tar = ["/usr/bin/tar", "/bin/tar"]
        .into_iter()
        .map(PathBuf::from)
        .find(|path| path.is_file())
        .unwrap();
    assert!(
        Command::new(&tar)
            .arg("-czf")
            .arg(&archive)
            .arg("-C")
            .arg(&content)
            .arg("pyrefly")
            .status()
            .unwrap()
            .success()
    );
    std::os::unix::fs::symlink(&tar, host.bin().join("tar")).unwrap();
    host.recording_tool(
        "curl",
        &format!(
            "while [ $# -gt 1 ]; do if [ \"$1\" = --output ]; then /bin/cp '{}' \"$2\"; exit $?; fi; shift; done; exit 22",
            archive.display()
        ),
    );
    // GNU tar runs `gzip` from the PATH; without it the install is refused before anything runs.
    let output = host.cli(&["producer", "install", "pyrefly", "--yes"]);
    assert!(
        text(&output.stderr).contains("prerequisite_missing: gzip"),
        "{output:?}"
    );
    let gzip = ["/usr/bin/gzip", "/bin/gzip"]
        .into_iter()
        .map(PathBuf::from)
        .find(|path| path.is_file())
        .unwrap();
    std::os::unix::fs::symlink(&gzip, host.bin().join("gzip")).unwrap();
    assert_eq!(host.recorded(), None, "nothing ran");
    let output = host.cli(&["producer", "install", "pyrefly", "--yes", "--json"]);
    assert!(!output.status.success(), "{output:?}");
    let stderr = text(&output.stderr);
    assert!(
        stderr.contains("install_failed: the downloaded pyrefly has sha256 "),
        "{stderr}"
    );
    let recorded = host.recorded().unwrap();
    assert!(
        recorded.contains(&format!(
            "https://github.com/pyrefly-org/pyrefly/releases/download/1.6.0-dev.2/pyrefly-{}.tar.gz\n",
            pyrefly_asset()
        )),
        "{recorded}"
    );
    let local_bin = host.home().join(".local/bin");
    assert!(!local_bin.join("pyrefly").exists());
    // The private directory the release was fetched into is gone.
    assert_eq!(fs::read_dir(&local_bin).unwrap().count(), 0);
}

#[test]
fn a_shim_or_hash_mismatch_is_unverifiable() {
    let host = Host::new(&["a.ts", "A.java"]);
    // A version-manager shim: a script, not an npm package entry point.
    write_exe(
        &host.bin().join("scip-typescript"),
        b"#!/bin/sh\nexec mise x -- scip-typescript \"$@\"\n",
    );
    host.node();
    // A scip-java launcher whose bytes are not the pinned hash.
    write_exe(&host.bin().join("scip-java"), b"#!/bin/sh\n");
    let report = host.doctor();
    let ts = entry(&report, "scip-typescript");
    assert_eq!(ts["state"], "unverifiable", "{ts}");
    assert!(ts["reason"].as_str().unwrap().contains("shim"), "{ts}");
    assert_eq!(ts["installCommand"], TS_INSTALL);
    let java = entry(&report, "scip-java");
    assert_eq!(java["state"], "unverifiable", "{java}");
    assert!(
        java["reason"]
            .as_str()
            .unwrap()
            .starts_with("executable sha256"),
        "{java}"
    );
}

#[test]
fn a_missing_runtime_is_prerequisite_missing() {
    let host = Host::new(&["a.ts", "lib.rs"]);
    host.npm_package("scip-typescript", "0.4.0");
    // A rust-analyzer binary for the pinned toolchain, but no rustup to run it.
    let target = format!(
        "{}-{}",
        "1.99.1",
        match std::env::consts::OS {
            "macos" => format!("{}-apple-darwin", std::env::consts::ARCH),
            _ => format!("{}-unknown-linux-gnu", std::env::consts::ARCH),
        }
    );
    write_exe(
        &host
            .home()
            .join(".rustup/toolchains")
            .join(target)
            .join("bin/rust-analyzer"),
        b"#!/bin/sh\n",
    );
    let report = host.doctor();
    let ts = entry(&report, "scip-typescript");
    assert_eq!(ts["state"], "prerequisiteMissing", "{ts}");
    assert_eq!(ts["reason"], "no node on the declared PATH");
    let node = &ts["prerequisites"][0];
    assert_eq!(node["name"], "node");
    assert_eq!(node["present"], false);
    let rust = entry(&report, "rust-analyzer");
    assert_eq!(rust["state"], "prerequisiteMissing", "{rust}");
    assert_eq!(rust["reason"], "no rustup on the declared PATH");
}

#[test]
fn install_without_a_terminal_or_yes_refuses_and_runs_nothing() {
    let host = Host::new(&["a.ts"]);
    host.node();
    host.recording_tool("npm", "");
    let output = host.cli(&["producer", "install", "scip-typescript"]);
    assert!(!output.status.success(), "{output:?}");
    assert!(text(&output.stdout).contains(TS_INSTALL), "{output:?}");
    assert!(
        text(&output.stderr).contains("confirmation_required"),
        "{output:?}"
    );
    assert_eq!(host.recorded(), None, "nothing ran");
}

#[test]
fn install_yes_runs_only_the_pinned_command_then_rechecks() {
    let host = Host::new(&["a.ts"]);
    host.node();
    // The fake npm installs the pinned package where resolution looks for it.
    host.recording_tool("npm", &host.ts_package_install());
    let output = host.cli(&["producer", "install", "scip-typescript", "--yes", "--json"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        host.recorded().unwrap(),
        "install\n-g\n@sourcegraph/scip-typescript@0.4.0\n-- RUSTUP_AUTO_INSTALL=\n",
        "exactly the pinned argv, once"
    );
    assert!(text(&output.stderr).contains(TS_INSTALL), "{output:?}");
    let after: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(after["name"], "scip-typescript");
    assert_eq!(after["state"], "ready", "{after}");

    // Ready now: a second install runs nothing.
    fs::remove_file(host.record()).unwrap();
    let again = host.cli(&["producer", "install", "scip-typescript", "--yes"]);
    assert!(again.status.success(), "{again:?}");
    assert!(text(&again.stdout).contains("already ready"), "{again:?}");
    assert_eq!(host.recorded(), None);
}

#[test]
fn install_rust_analyzer_adds_the_component_without_auto_installing() {
    let host = Host::new(&["lib.rs"]);
    let target = match std::env::consts::OS {
        "macos" => format!("{}-apple-darwin", std::env::consts::ARCH),
        _ => format!("{}-unknown-linux-gnu", std::env::consts::ARCH),
    };
    fs::create_dir_all(
        host.home()
            .join(".rustup/toolchains")
            .join(format!("1.99.1-{target}")),
    )
    .unwrap();
    host.recording_tool("rustup", "");
    let output = host.cli(&["producer", "install", "rust-analyzer", "--yes", "--json"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        host.recorded().unwrap(),
        "component\nadd\nrust-analyzer\n--toolchain\n1.99.1\n-- RUSTUP_AUTO_INSTALL=0\n"
    );
    let after: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(after["state"], "missing", "the fake added nothing: {after}");
}

#[test]
fn install_with_a_missing_prerequisite_refuses_typed_and_runs_nothing() {
    // npm is present, node is not.
    let host = Host::new(&["a.ts", "lib.rs"]);
    host.recording_tool("npm", "");
    let output = host.cli(&["producer", "install", "scip-typescript", "--yes"]);
    assert!(!output.status.success(), "{output:?}");
    let stderr = text(&output.stderr);
    assert!(stderr.contains("prerequisite_missing: node"), "{stderr}");
    assert!(
        stderr.contains("Trellis does not install prerequisites"),
        "{stderr}"
    );
    assert_eq!(host.recorded(), None, "nothing ran");

    // rustup is present, the pinned toolchain is not: adding the component would install it.
    host.recording_tool("rustup", "");
    let output = host.cli(&["producer", "install", "rust-analyzer", "--yes"]);
    assert!(!output.status.success(), "{output:?}");
    assert!(
        text(&output.stderr).contains("prerequisite_missing: rust toolchain"),
        "{output:?}"
    );
    assert_eq!(host.recorded(), None, "nothing ran");

    // No curl at all.
    let output = host.cli(&["producer", "install", "scip-java", "--yes"]);
    assert!(!output.status.success(), "{output:?}");
    assert!(
        text(&output.stderr).contains("prerequisite_missing: curl"),
        "{output:?}"
    );
}

/// Prime2 #881 finding 1: the installer's own output must not reach stdout under `--json`.
#[test]
fn install_json_keeps_a_noisy_installers_output_off_stdout() {
    let noisy = |host: &Host| {
        let then = format!(
            "echo 'added 1 package in 2s'\necho 'npm warn deprecated' >&2\n{}",
            host.ts_package_install()
        );
        host.node();
        host.recording_tool("npm", &then);
    };
    let host = Host::new(&["a.ts"]);
    noisy(&host);
    let output = host.cli(&["producer", "install", "scip-typescript", "--yes", "--json"]);
    assert!(output.status.success(), "{output:?}");
    // Exactly one JSON document on stdout.
    let after: Value = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|error| panic!("stdout is not one JSON document ({error}): {output:?}"));
    assert_eq!(after["state"], "ready", "{after}");
    let stderr = text(&output.stderr);
    assert!(stderr.contains("added 1 package in 2s"), "{stderr}");
    assert!(stderr.contains("npm warn deprecated"), "{stderr}");

    // Control: without --json the installer's stdout stays on stdout.
    let host = Host::new(&["a.ts"]);
    noisy(&host);
    let output = host.cli(&["producer", "install", "scip-typescript", "--yes"]);
    assert!(output.status.success(), "{output:?}");
    assert!(
        text(&output.stdout).contains("added 1 package in 2s"),
        "{output:?}"
    );
}

/// #1510: scip-java's run prerequisite is a JDK, at `JAVA_HOME` or on the declared PATH; a
/// `java` outside a JDK home is not one. A verified launcher without one is
/// `prerequisiteMissing`.
#[test]
fn scip_java_needs_a_jdk() {
    let host = Host::new(&["A.java"]);
    let jdk_need = |host: &Host| {
        let report = host.doctor();
        let entry = entry(&report, "scip-java");
        let need = entry["prerequisites"]
            .as_array()
            .unwrap()
            .iter()
            .find(|need| need["name"] == "JDK")
            .unwrap()
            .clone();
        assert_eq!(need["neededFor"], json!(["run"]));
        need
    };
    let need = jdk_need(&host);
    assert_eq!(need["present"], false);
    assert_eq!(
        need["detail"],
        "no JDK: set JAVA_HOME or put a JDK's java on the declared PATH"
    );
    // A bare `java` is not a JDK.
    write_exe(&host.bin().join("java"), b"#!/bin/sh\n");
    assert_eq!(jdk_need(&host)["present"], false);
    fs::remove_file(host.bin().join("java")).unwrap();
    let home = host.jdk();
    let need = jdk_need(&host);
    assert_eq!(need["present"], true);
    assert_eq!(need["detail"], home.display().to_string());
}

/// #1510: the pinned scip-java install fetches the release launcher with curl, https only and
/// bounded, and installs nothing when the download is not the pinned bytes.
#[test]
fn install_scip_java_refuses_a_download_that_is_not_the_pin() {
    let host = Host::new(&["A.java"]);
    let local_bin = host.home().join(".local/bin");
    // A fake curl that writes the wrong bytes to its --output.
    host.recording_tool(
        "curl",
        "while [ \"$#\" -gt 0 ]; do if [ \"$1\" = --output ]; then printf 'wrong' > \"$2\"; fi; shift; done",
    );
    let output = host.cli(&["producer", "install", "scip-java", "--yes", "--json"]);
    assert!(!output.status.success(), "{output:?}");
    let stderr = text(&output.stderr);
    assert!(
        stderr.contains("install_failed: the download has sha256"),
        "{stderr}"
    );
    assert!(stderr.contains("nothing was installed"), "{stderr}");
    let recorded = host.recorded().unwrap();
    for flag in [
        "--proto\n=https\n",
        "--proto-redir\n=https\n",
        "--max-filesize\n268435456\n",
    ] {
        assert!(recorded.contains(flag), "{recorded}");
    }
    assert!(
        recorded.contains(
            "https://github.com/scip-code/scip-java/releases/download/v0.14.2/scip-java-v0.14.2\n"
        ),
        "{recorded}"
    );
    assert!(!local_bin.join("scip-java").exists());
    // The private download directory is gone.
    assert_eq!(fs::read_dir(&local_bin).unwrap().count(), 0);
}

/// #1510: a download whose SHA-256 is the pin is made executable and moved into place.
#[test]
fn a_verified_download_is_installed_executable() {
    let host = Host::new(&[]);
    host.recording_tool(
        "curl",
        "while [ \"$#\" -gt 0 ]; do if [ \"$1\" = --output ]; then printf 'launcher' > \"$2\"; fi; shift; done",
    );
    let destination = host.home().join(".local/bin/scip-java");
    let download = doctor::DownloadInstall {
        url: "https://example.invalid/scip-java".into(),
        sha256: hex::encode(sha2::Sha256::digest(b"launcher")),
        destination: destination.clone(),
    };
    install::install_download(
        &download,
        &host.bin().join("curl"),
        &install::ChildOutput::Stderr,
    )
    .unwrap();
    assert_eq!(fs::read(&destination).unwrap(), b"launcher");
    let mode = fs::metadata(&destination).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o755);
    // A failed fetch leaves the installed launcher as it was.
    host.recording_tool("curl", "exit 22");
    let error = install::install_download(
        &download,
        &host.bin().join("curl"),
        &install::ChildOutput::Stderr,
    )
    .unwrap_err();
    assert!(
        error
            .to_string()
            .starts_with("install_failed: `curl` exited"),
        "{error}"
    );
    assert_eq!(fs::read(&destination).unwrap(), b"launcher");
}

/// Prime2 #881 finding 3: an explicit workspace that cannot be discovered, or an invalid
/// declared environment, is reported with a typed field and exit 0.
#[test]
fn doctor_reports_discovery_and_environment_failures_and_exits_zero() {
    let host = Host::new(&["a.ts"]);
    let missing = host.root().join("no-such-checkout");
    let missing = missing.to_str().unwrap();
    let output = host.cli(&["producer", "doctor", "--workspace", missing, "--json"]);
    assert!(output.status.success(), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["workspace"], Value::Null);
    assert_eq!(
        report["workspaceError"]["code"], "workspace_unavailable",
        "{report}"
    );
    assert!(report["workspaceError"]["message"].as_str().unwrap() != "");
    assert_eq!(report["producers"].as_array().unwrap().len(), 4);
    assert!(
        report["producers"]
            .as_array()
            .unwrap()
            .iter()
            .all(|entry| entry["relevant"] == true)
    );
    let output = host.cli(&["producer", "doctor", "--workspace", missing]);
    assert!(output.status.success(), "{output:?}");
    assert!(
        text(&output.stdout).contains("Checkout: workspace_unavailable: "),
        "{output:?}"
    );

    // No HOME: the declared environment is invalid, so nothing can be checked.
    let output = host.cli_with(
        &["producer", "doctor", "--json"],
        &host.bin().display().to_string(),
        false,
    );
    assert!(output.status.success(), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        report["environmentError"]["code"], "environment_invalid",
        "{report}"
    );
    assert_eq!(report["producers"], json!([]));

    // Control: a valid explicit workspace has neither error.
    let checkout = host.checkout();
    let output = host.cli(&[
        "producer",
        "doctor",
        "--workspace",
        checkout.to_str().unwrap(),
        "--json",
    ]);
    assert!(output.status.success(), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["workspace"], checkout.display().to_string());
    assert_eq!(report["workspaceError"], Value::Null);
    assert_eq!(report["environmentError"], Value::Null);
    assert_eq!(report["languages"], json!(["typescript"]));

    // Invalid usage still fails.
    assert!(
        !host
            .cli(&["producer", "doctor", "--bogus"])
            .status
            .success()
    );
}

/// Owner ruling 2026-11-10: scip-java installs to `~/.local/bin/scip-java` under the
/// declared HOME, creating `~/.local/bin` first; doctor hints when it is not on the PATH.
#[test]
fn install_scip_java_creates_the_local_bin_it_names() {
    let host = Host::new(&["A.java"]);
    let local_bin = host.home().join(".local/bin");
    host.recording_tool("curl", "exit 22");
    let output = host.cli(&["producer", "install", "scip-java", "--yes", "--json"]);
    assert!(!output.status.success(), "{output:?}");
    let stderr = text(&output.stderr);
    assert!(
        stderr.contains(&format!("(creates {} first)", local_bin.display())),
        "{stderr}"
    );
    assert!(stderr.contains(&format!(
        "install it at {}",
        local_bin.join("scip-java").display()
    )));
    assert!(local_bin.is_dir());

    // A launcher already at ~/.local/bin, which is not on the declared PATH: doctor says so.
    write_exe(&local_bin.join("scip-java"), b"#!/bin/sh\n");
    let report = host.doctor();
    let java = entry(&report, "scip-java");
    assert_eq!(java["state"], "missing", "{java}");
    let hint = java["hint"].as_str().unwrap();
    assert!(
        hint.contains(&format!(
            "{} is not on the declared PATH",
            local_bin.display()
        )),
        "{hint}"
    );
}

/// A fake `bash` that reports `version` as `bash --version` does.
fn fake_bash(dir: &Path, version: &str) {
    write_exe(
        &dir.join("bash"),
        format!("#!/bin/sh\necho 'GNU bash, version {version}(1)-release (fake)'\n").as_bytes(),
    );
}

fn build_warning(host: &Host) -> Value {
    entry(&host.doctor(), "scip-java")["buildWarning"].clone()
}

/// #1755: a Maven checkout whose trusted scip-java build would run the javac wrapper under a
/// bash older than 4 gets `scip_java_bash_unsupported`, naming upstream #987 and the
/// `.mvn/maven.config` workaround, in the JSON and the text report. The bash is the first on
/// the run's child `PATH`: here the declared `mvn`'s directory, as the checkout has no `mvnw`.
#[test]
fn maven_on_bash_3_warns_with_the_workaround() {
    let host = Host::new(&["pom.xml", "src/main/java/A.java"]);
    host.jdk();
    write_exe(&host.bin().join("mvn"), b"#!/bin/sh\n");
    fake_bash(&host.bin(), "3.2.57");
    let warning = build_warning(&host);
    assert_eq!(warning["code"], "scip_java_bash_unsupported", "{warning}");
    let message = warning["message"].as_str().unwrap();
    for part in [
        host.bin().join("bash").display().to_string().as_str(),
        "(bash 3)",
        "LAUNCHER_ARGS[@]: unbound variable",
        "scip-code/scip-java#987",
        "-Dmaven.compiler.maxmem=1024m",
        ".mvn/maven.config",
    ] {
        assert!(message.contains(part), "{part}: {message}");
    }
    let output = host.cli(&["producer", "doctor"]);
    assert!(
        text(&output.stdout).contains("  warning: scip_java_bash_unsupported: "),
        "{}",
        text(&output.stdout)
    );
}

/// #1755: no warning once `.mvn/maven.config` sets the compiler's `maxmem` or `meminitial` to a
/// value in megabytes, or when the run's bash is 4 or newer.
#[test]
fn maven_warning_is_suppressed_by_the_workaround_or_a_newer_bash() {
    let host = Host::new(&["pom.xml", "src/main/java/A.java"]);
    host.jdk();
    write_exe(&host.bin().join("mvn"), b"#!/bin/sh\n");
    fake_bash(&host.bin(), "3.2.57");
    assert_eq!(build_warning(&host)["code"], "scip_java_bash_unsupported");
    let config = host.checkout().join(".mvn/maven.config");
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    for option in [
        "-Dmaven.compiler.maxmem=1024m\n",
        "-T\n1C\n-Dmaven.compiler.meminitial=64m\n",
    ] {
        fs::write(&config, option).unwrap();
        assert_eq!(build_warning(&host), Value::Null, "{option}");
    }
    // A commented-out key, an unrelated property that mentions one, or a value the compiler
    // plugin ignores (a bare key's `true`, `1g`) configures nothing.
    for option in [
        "-T 1C\n",
        "# -Dmaven.compiler.maxmem=1024m\n",
        "-Dfoo=meminitial -Dbar=maven.compiler.maxmem\n",
        "-Dmaven.compiler.maxmem=\n",
        "-Dexample=some text -Dmaven.compiler.maxmem=1024m\n",
        "-Dmaven.compiler.maxmem=1024m\n-Dmaven.compiler.maxmem=\n",
        "-Dmaven.compiler.maxmem\n",
        "-Dmaven.compiler.maxmem=1g\n",
    ] {
        fs::write(&config, option).unwrap();
        assert_eq!(
            build_warning(&host)["code"],
            "scip_java_bash_unsupported",
            "{option}"
        );
    }
    fs::write(&config, "-T 1C\n-D maven.compiler.maxmem=1024m\n").unwrap();
    assert_eq!(build_warning(&host), Value::Null);
    fs::write(&config, "-T 1C\n").unwrap();
    fake_bash(&host.bin(), "5.2.37");
    assert_eq!(build_warning(&host), Value::Null);
}

/// #1755: a Gradle checkout runs no javac wrapper script, so it gets no warning on bash 3.
#[test]
fn gradle_gets_no_bash_warning() {
    let host = Host::new(&["build.gradle", "src/main/java/A.java"]);
    host.jdk();
    write_exe(&host.bin().join("gradle"), b"#!/bin/sh\n");
    write_exe(&host.bin().join("mvn"), b"#!/bin/sh\n");
    fake_bash(&host.bin(), "3.2.57");
    assert_eq!(build_warning(&host), Value::Null);
}

/// #1755: Maven 3.9 reads `.mvn/maven.config` one argument per line, skipping blank and `#`
/// lines, and the last definition of a key wins. Only an effective `maxmem` or `meminitial`
/// that maven-compiler-plugin 3.13.0 accepts counts: digits, optionally followed by `m` or `M`.
/// Prime2's Maven 3.9.12 cases: a property value holding the text `-Dmaven.compiler.maxmem=...`
/// defines only its own key; a later empty definition leaves the effective value empty; and
/// the plugin ignores `1g` and a bare key's `true`, so javac still gets no `-J` option.
#[test]
fn maven_config_workaround_needs_a_defined_compiler_memory_key() {
    for (config, set) in [
        ("-Dmaven.compiler.maxmem=1024m", true),
        ("-Dmaven.compiler.maxmem=2048M", true),
        ("-Dmaven.compiler.maxmem=1024", true),
        ("-T\n1C\n  -Dmaven.compiler.meminitial=64m  ", true),
        ("-D maven.compiler.maxmem=1024m", true),
        ("-D\nmaven.compiler.maxmem=1024m", true),
        ("--define\nmaven.compiler.meminitial=64m", true),
        ("--define=maven.compiler.maxmem=2048m", true),
        (
            "-Dmaven.compiler.maxmem=\n-Dmaven.compiler.maxmem=1024m",
            true,
        ),
        (
            "-Dmaven.compiler.maxmem=1g\n-Dmaven.compiler.meminitial=64m",
            true,
        ),
        ("", false),
        ("# -Dmaven.compiler.maxmem=1024m", false),
        ("  # -Dmaven.compiler.meminitial=64m", false),
        ("-Dfoo=meminitial", false),
        ("-Dfoo=maven.compiler.maxmem", false),
        ("-Dexample=some text -Dmaven.compiler.maxmem=1024m", false),
        (
            "-Dmaven.compiler.maxmem=1024m\n-Dmaven.compiler.maxmem=",
            false,
        ),
        ("-Dmaven.compiler.maxmem=", false),
        // Maven defines a bare key as `true`, which the plugin ignores, as it does `1g`.
        ("-Dmaven.compiler.maxmem", false),
        ("-Dmaven.compiler.maxmem=true", false),
        ("-Dmaven.compiler.maxmem=1g", false),
        ("-Dmaven.compiler.meminitial=2G", false),
        ("-Dmaven.compiler.maxmem=1024k", false),
        // A suffix without digits: javac rejects `-J-Xmxm`.
        ("-Dmaven.compiler.maxmem=m", false),
        ("-Dmaven.compiler.meminitial=M", false),
        ("-Dmaven.compiler.maxmem=mm", false),
        (
            "-Dmaven.compiler.maxmem=1024m\n-Dmaven.compiler.maxmem=1g",
            false,
        ),
        ("maven.compiler.maxmem=1024m", false),
        ("-Dmaven.compiler.maxmemory=1024m", false),
        ("-D", false),
    ] {
        assert_eq!(
            doctor::maven_config_sets_compiler_memory(config),
            set,
            "{config:?}"
        );
    }
}

/// The processes still alive (not zombies) in process group `pgid`.
fn live_in_group(pgid: &str) -> Vec<String> {
    let output = Command::new("/bin/ps")
        .args(["-A", "-o", "pid=,pgid=,stat="])
        .output()
        .unwrap();
    text(&output.stdout)
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>())
        .filter(|fields| fields.len() == 3 && fields[1] == pgid && !fields[2].starts_with('Z'))
        .map(|fields| fields.join(" "))
        .collect()
}

/// #1755: one deadline bounds the bash probe's output as well as its exit. A wrapper that
/// prints a version and exits 0, but leaves a descendant holding its stdout, never reaches end
/// of output: the probe kills its process group at the deadline, reports no version, and
/// doctor gives no warning, where an unbounded read would wait out the 120-second descendant
/// and then warn.
#[test]
fn a_probe_whose_descendant_holds_stdout_is_bounded_and_unknown() {
    let host = Host::new(&["pom.xml", "src/main/java/A.java"]);
    host.jdk();
    write_exe(&host.bin().join("mvn"), b"#!/bin/sh\n");
    write_exe(
        &host.bin().join("bash"),
        format!(
            "#!/bin/sh\necho $$ > '{group}'\n/bin/sleep 120 &\necho 'GNU bash, version 3.2.57(1)-release (fake)'\n",
            group = host.record().display()
        )
        .as_bytes(),
    );
    // Unbounded, the probe would read to end of output, find bash 3 and warn.
    assert_eq!(build_warning(&host), Value::Null);
    let group = host.recorded().unwrap();
    assert_eq!(live_in_group(group.trim()), Vec::<String>::new());
}

/// #1755: a wrapper that prints a version, closes its stdout and then waits for a descendant
/// whose output goes elsewhere reaches end of output, but its leader is still running at the
/// deadline. The probe kills the whole group there too: no process of the group survives
/// doctor, and the version is unknown, so there is no warning.
#[test]
fn a_probe_whose_leader_outlives_its_output_is_group_killed() {
    let host = Host::new(&["pom.xml", "src/main/java/A.java"]);
    host.jdk();
    write_exe(&host.bin().join("mvn"), b"#!/bin/sh\n");
    write_exe(
        &host.bin().join("bash"),
        format!(
            "#!/bin/sh\necho $$ > '{group}'\n/bin/sleep 120 >/dev/null 2>&1 &\n\
             echo 'GNU bash, version 3.2.57(1)-release (fake)'\nexec >&-\nwait\n",
            group = host.record().display()
        )
        .as_bytes(),
    );
    assert_eq!(build_warning(&host), Value::Null);
    let group = host.recorded().unwrap();
    assert_eq!(live_in_group(group.trim()), Vec::<String>::new());
}

/// #1755: a bash whose `--version` exits unsuccessfully has no known version, so no warning.
#[test]
fn a_failing_version_probe_gives_no_warning() {
    let host = Host::new(&["pom.xml", "src/main/java/A.java"]);
    host.jdk();
    write_exe(&host.bin().join("mvn"), b"#!/bin/sh\n");
    write_exe(
        &host.bin().join("bash"),
        b"#!/bin/sh\necho 'GNU bash, version 3.2.57(1)-release (fake)'\nexit 2\n",
    );
    assert_eq!(build_warning(&host), Value::Null);
}

/// #1755: doctor reads at most 64 KiB of `.mvn/maven.config` and suppresses the warning only
/// when the whole file fits. A file exactly at the bound with a valid value suppresses it; one
/// past the bound warns, whether or not an override follows the bound (Prime2's 67,555-byte case:
/// `1024m` at the top, an empty override after 64 KiB).
#[test]
fn an_oversized_maven_config_never_suppresses_the_warning() {
    const BOUND: usize = 64 * 1024;
    let host = Host::new(&["pom.xml", "src/main/java/A.java"]);
    host.jdk();
    write_exe(&host.bin().join("mvn"), b"#!/bin/sh\n");
    fake_bash(&host.bin(), "3.2.57");
    let config = host.checkout().join(".mvn/maven.config");
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    // `-Dmaven.compiler.maxmem=1024m`, then comment lines to `len` bytes, then `tail`.
    let padded = |len: usize, tail: &str| {
        let mut text = String::from("-Dmaven.compiler.maxmem=1024m\n");
        while text.len() + tail.len() < len {
            let line = (len - tail.len() - text.len()).min(80);
            text.push_str(&"#".repeat(line - 1));
            text.push('\n');
        }
        text.push_str(tail);
        assert_eq!(text.len(), len);
        text
    };
    fs::write(&config, padded(BOUND, "")).unwrap();
    assert_eq!(build_warning(&host), Value::Null);
    let override_line = "-Dmaven.compiler.maxmem=\n";
    fs::write(&config, padded(BOUND, override_line)).unwrap();
    assert_eq!(build_warning(&host)["code"], "scip_java_bash_unsupported");
    for config_text in [padded(67_555, override_line), padded(BOUND + 1, "")] {
        fs::write(&config, &config_text).unwrap();
        assert_eq!(
            build_warning(&host)["code"],
            "scip_java_bash_unsupported",
            "{} bytes",
            config_text.len()
        );
    }
}
