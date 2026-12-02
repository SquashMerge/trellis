#![cfg(feature = "test-support")]
//! #1459: `trellis rules diff --base-workspace`, whose base side is another Git worktree at
//! its own commit, indexed by the same daemon and evaluated under its own rules file.
use crate::cli::{FixtureDaemon, command, isolated_command};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const RULES: &str = "version = 1\n[layers.high]\norder = 1\npaths = [\"src/high.rs\"]\n\
    [layers.low]\norder = 2\npaths = [\"src/low.rs\", \"src/mid.rs\", \"src/side.rs\"]\n";
const UPWARD: &str = "pub fn run() { crate::high::target(); }\n";
const CLEAN: &str = "pub fn run() {}\n";

fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn write(root: &Path, files: &[(&str, &str)]) {
    for (path, text) in files {
        fs::write(root.join(path), text).unwrap();
    }
}

/// A repository at `parent/source` whose first commit is checked out in the worktree
/// `parent/base`, and whose second commit is the source checkout's. At the base, `mid.rs`
/// and `side.rs` reference the higher layer. At the head, `low.rs` does and `mid.rs` no
/// longer does, and the head's rules file excepts `side.rs`'s pair.
fn two_worktrees(parent: &Path) -> (PathBuf, PathBuf) {
    let root = parent.join("source");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir(root.join(".trellis")).unwrap();
    git(&root, &["init", "-q"]);
    write(
        &root,
        &[
            ("src/lib.rs", "mod high; mod low; mod mid; mod side;\n"),
            ("src/high.rs", "pub fn target() {}\n"),
            ("src/low.rs", CLEAN),
            ("src/mid.rs", UPWARD),
            ("src/side.rs", UPWARD),
            (".trellis/rules.toml", RULES),
        ],
    );
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-q", "-m", "base"]);
    let base = parent.join("base");
    git(
        &root,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            base.to_str().unwrap(),
            "HEAD",
        ],
    );
    let excepted = format!(
        "{RULES}[[exceptions]]\nrule = \"$layers\"\n\
         target = {{ language = \"rust\", path = \"src/side.rs\" }}\n\
         destination = {{ language = \"rust\", path = \"src/high.rs\" }}\n\
         reason = \"Reviewed at the head\"\n"
    );
    write(
        &root,
        &[
            ("src/low.rs", UPWARD),
            ("src/mid.rs", CLEAN),
            (".trellis/rules.toml", &excepted),
        ],
    );
    git(&root, &["commit", "-q", "-am", "head"]);
    (root.canonicalize().unwrap(), base.canonicalize().unwrap())
}

fn diff(home: &Path, root: &Path, base: &Path) -> Output {
    isolated_command(home)
        .env("TRELLIS_TEST_DAEMON_PID_FILE", home.join("auto-daemon.pid"))
        .args(["rules", "diff", "--format", "json", "--workspace"])
        .arg(root)
        .arg("--base-workspace")
        .arg(base)
        .output()
        .unwrap()
}

fn payload(output: &Output) -> Value {
    let value: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|_| {
        panic!(
            "no JSON answer: {}",
            String::from_utf8_lossy(&output.stderr)
        )
    });
    value["payload"].clone()
}

/// A typed refusal: the command fails with `code` and prints no partial answer.
fn refused(output: &Output, code: &str) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(output.stdout.is_empty(), "no partial result: {stderr}");
    assert!(stderr.contains(&format!("Error: {code}")), "{stderr}");
}

/// The rules check of one worktree's head, which the diff's side must match.
fn check(home: &Path, root: &Path) -> Value {
    let output = isolated_command(home)
        .args(["rules", "check", "--format", "json", "--workspace"])
        .arg(root)
        .output()
        .unwrap();
    payload(&output)
}

/// Two worktrees at different commits: the base worktree, never indexed before, is selected
/// and indexed as a normal checkout. Deviations are new and fixed by the #1373 identity, each
/// side under its own rules file, which the answer reports; each row's hint names its side's
/// worktree.
#[test]
fn rules_diff_across_worktrees_reports_new_and_fixed_under_each_rules_file() {
    let temp = tempfile::TempDir::new().unwrap();
    let home = temp.path().join("home");
    let (root, base) = two_worktrees(temp.path());
    let daemon = FixtureDaemon::new(&home);

    let output = diff(&home, &root, &base);
    assert!(
        !output.status.success(),
        "a new deviation fails the command"
    );
    let answer = payload(&output);
    assert_eq!(
        answer["counts"],
        json!({"new":1,"fixed":2,"unconfirmed":0,"unchanged":0,"exceptions":0}),
        "{answer}"
    );
    let rows = |field: &str| -> Vec<String> {
        answer[field]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| {
                assert_eq!(row["rule"], "$layers");
                assert_eq!(
                    row["destination"],
                    json!({"language":"rust","path":"src/high.rs"})
                );
                row["source"]["path"].as_str().unwrap().to_owned()
            })
            .collect()
    };
    assert_eq!(rows("new"), ["src/low.rs"]);
    assert_eq!(rows("fixed"), ["src/mid.rs", "src/side.rs"]);
    // The head's rules file excepts side.rs's pair, and the base's does not: each side was
    // evaluated under its own file. Under one file it would be excepted on both sides.
    let side = &answer["fixed"][1];
    assert_eq!(
        side["base"],
        json!({"status":"deviates","excepted":false,"referenceCount":1})
    );
    assert_eq!(
        side["head"],
        json!({"status":"deviates","excepted":true,"referenceCount":1})
    );

    // Each side is its worktree's own `rules check`, at its own index and revision.
    let base_check = check(&home, &base);
    let head_check = check(&home, &root);
    assert_ne!(base_check["rulesFile"], head_check["rulesFile"]);
    assert_eq!(
        answer["baseWorkspace"],
        json!({"root":base.to_str().unwrap(),"rulesFile":base_check["rulesFile"]})
    );
    assert_eq!(answer["rulesFile"], head_check["rulesFile"]);
    let pin = |value: &Value| json!({"indexGeneration":value["indexGeneration"],"indexRevision":value["indexRevision"]});
    assert_eq!(answer["base"], pin(&base_check));
    assert_eq!(pin(&answer), pin(&head_check));
    assert_ne!(
        answer["base"]["indexGeneration"], answer["indexGeneration"],
        "each worktree has its own index"
    );
    let hint = |row: &Value| row["nextCall"]["arguments"].clone();
    assert_eq!(hint(&answer["new"][0])["workspace"], root.to_str().unwrap());
    assert_eq!(hint(&answer["new"][0])["expectedBasis"], pin(&answer));
    assert_eq!(
        hint(&answer["fixed"][0])["workspace"],
        base.to_str().unwrap()
    );
    assert_eq!(hint(&answer["fixed"][0])["expectedBasis"], answer["base"]);
    assert!(
        answer["limitations"][0]
            .as_str()
            .unwrap()
            .contains("own .trellis/rules.toml"),
        "{answer}"
    );

    // A relative base path names the same worktree.
    let relative = isolated_command(&home)
        .current_dir(&root)
        .args([
            "rules",
            "diff",
            "--format",
            "json",
            "--base-workspace",
            "../base",
        ])
        .output()
        .unwrap();
    assert_eq!(payload(&relative)["counts"], answer["counts"]);

    // The two worktrees' indexes are kept as any checkout's: diffing again answers the same.
    assert_eq!(payload(&diff(&home, &root, &base)), answer);
    drop(daemon);
}

/// Each refusal of the base path is typed, with no partial answer: a missing path, a
/// directory that is not a Git worktree, the head's own worktree (by another spelling too),
/// and `--base` with `--base-workspace`. A base without a rules file fails `rules_not_found`
/// for the base, and an invalid one names the base worktree beside its located diagnostic.
#[test]
fn rules_diff_base_workspace_refusals_are_typed() {
    let temp = tempfile::TempDir::new().unwrap();
    let home = temp.path().join("home");
    let (root, base) = two_worktrees(temp.path());
    let daemon = FixtureDaemon::new(&home);

    refused(
        &diff(&home, &root, &temp.path().join("missing")),
        "base_workspace_not_found",
    );
    let plain = temp.path().join("plain");
    fs::create_dir(&plain).unwrap();
    refused(&diff(&home, &root, &plain), "base_workspace_not_checkout");
    // A directory with an empty `.git` is proven no worktree by Git, not a transient failure.
    let empty_git = temp.path().join("empty-git");
    fs::create_dir_all(empty_git.join(".git")).unwrap();
    refused(
        &diff(&home, &root, &empty_git),
        "base_workspace_not_checkout",
    );
    // A symlink to the base worktree is refused under every spelling of its final name.
    let alias = temp.path().join("alias");
    std::os::unix::fs::symlink(&base, &alias).unwrap();
    let alias = alias.to_str().unwrap();
    for spelling in [alias.to_owned(), format!("{alias}/"), format!("{alias}/.")] {
        refused(
            &diff(&home, &root, Path::new(&spelling)),
            "base_workspace_not_checkout",
        );
    }
    refused(&diff(&home, &root, &root), "base_workspace_is_head");
    refused(
        &diff(&home, &root, &root.join("src").join("..")),
        "base_workspace_is_head",
    );
    let both = isolated_command(&home)
        .args(["rules", "diff", "--format", "json", "--workspace"])
        .arg(&root)
        .args(["--base", "x:1", "--base-workspace"])
        .arg(&base)
        .output()
        .unwrap();
    assert!(!both.status.success());
    assert!(both.stdout.is_empty());

    fs::remove_file(base.join(".trellis/rules.toml")).unwrap();
    refused(
        &diff(&home, &root, &base),
        "rules_not_found: base workspace",
    );
    fs::write(
        base.join(".trellis/rules.toml"),
        "version = 1\n[layers.high]\n",
    )
    .unwrap();
    let invalid = diff(&home, &root, &base);
    assert!(!invalid.status.success());
    let reply: Value = serde_json::from_slice(&invalid.stdout).unwrap();
    assert_eq!(reply["error"]["code"], "invalid_rules", "{reply}");
    assert_eq!(reply["baseWorkspace"], base.to_str().unwrap(), "{reply}");
    assert!(reply.get("payload").is_none(), "{reply}");
    drop(daemon);
}

/// A base worktree whose index has no head to answer from is `base_workspace_unavailable`,
/// with the cause: its first index is held at the daemon's startup hook past the first-head
/// wait. Its indexing continues, and once it publishes the diff answers.
#[test]
fn rules_diff_base_workspace_without_an_index_is_unavailable() {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixListener;
    use std::process::Stdio;
    // Keep Unix socket paths below the platform sockaddr_un bound.
    let temp = tempfile::Builder::new()
        .prefix("trellis-1459-")
        .tempdir_in("/tmp")
        .unwrap();
    let home = temp.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let (root, base) = two_worktrees(temp.path());
    // The head has a published index from an earlier daemon, so only the base waits.
    let earlier = FixtureDaemon::new(&home);
    let indexed = command(&root, &home, "index").output().unwrap();
    crate::child::assert_cli_success(&indexed, "head indexed");
    earlier.stop_attested().unwrap();

    // The next daemon's first activation, the base's, is held at its startup hook.
    let startup_path = home.join("startup.sock");
    let listener = UnixListener::bind(&startup_path).unwrap();
    let _daemon = FixtureDaemon::new(&home);
    let (stdout, stderr) = (
        temp.path().join("status.out"),
        temp.path().join("status.err"),
    );
    let mut status = command(&base, &home, "status")
        .env("TRELLIS_TEST_DAEMON_STARTUP_SOCKET", &startup_path)
        .env("TRELLIS_TEST_CLI_FIRST_INDEX_WAIT_MS", "1500")
        .stdin(Stdio::null())
        .stdout(Stdio::from(fs::File::create(&stdout).unwrap()))
        .stderr(Stdio::from(fs::File::create(&stderr).unwrap()))
        .spawn()
        .unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut held = None;
    trellis::testing::wait_until("the base's startup hook", || match listener.accept() {
        Ok((stream, _)) => {
            held = Some(stream);
            true
        }
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => false,
        Err(error) => panic!("accept the startup hook: {error}"),
    });
    let mut held = held.unwrap();
    held.set_nonblocking(false).unwrap();
    let _ = held.set_read_timeout(Some(trellis::testing::HANG_BACKSTOP));
    held.read_exact(&mut [0]).unwrap();

    let unavailable = diff(&home, &root, &base);
    refused(&unavailable, "base_workspace_unavailable: index_not_ready");

    // Released, the base's first index completes and the same diff answers.
    held.write_all(&[1]).unwrap();
    trellis::testing::wait_until("the held status read", || {
        status.try_wait().unwrap().is_some()
    });
    let mut settle = isolated_command(&home);
    settle.env("TRELLIS_TEST_DAEMON_PID_FILE", home.join("auto-daemon.pid"));
    crate::child::settled(settle, &base, None);
    let answered = diff(&home, &root, &base);
    assert_eq!(payload(&answered)["counts"]["new"], 1);
}

/// #1459 review: the base's admitted read stays held, and is fenced by its final checks, until
/// the reply is sent. A base worktree replaced after admission (here moved away while the read
/// is held at a hook) fails the diff typed, `identity_changed`, with no located diagnostic and
/// no payload from the invalidated read.
#[test]
fn rules_diff_fences_the_base_read_until_the_reply() {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixListener;
    use std::process::Stdio;
    // Keep Unix socket paths below the platform sockaddr_un bound.
    let temp = tempfile::Builder::new()
        .prefix("trellis-1459-")
        .tempdir_in("/tmp")
        .unwrap();
    let home = temp.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let (root, base) = two_worktrees(temp.path());
    let other = temp.path().join("other");
    git(
        &root,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            other.to_str().unwrap(),
            "HEAD~1",
        ],
    );
    let other = other.canonicalize().unwrap();
    // The diagnostic path: the base's rules file is invalid.
    fs::write(
        base.join(".trellis/rules.toml"),
        "version = 1\n[layers.high]\n",
    )
    .unwrap();
    let hook = home.join("base.sock");
    let listener = UnixListener::bind(&hook).unwrap();
    let _daemon = FixtureDaemon::new(&home);
    let held_diff = |base: &Path, name: &str| -> Output {
        let (stdout, stderr) = (
            temp.path().join(format!("{name}.out")),
            temp.path().join(format!("{name}.err")),
        );
        let mut child = isolated_command(&home)
            .env("TRELLIS_TEST_DAEMON_PID_FILE", home.join("auto-daemon.pid"))
            .env("TRELLIS_TEST_RULES_DIFF_BASE_SOCKET", &hook)
            .args(["rules", "diff", "--format", "json", "--workspace"])
            .arg(&root)
            .arg("--base-workspace")
            .arg(base)
            .stdin(Stdio::null())
            .stdout(Stdio::from(fs::File::create(&stdout).unwrap()))
            .stderr(Stdio::from(fs::File::create(&stderr).unwrap()))
            .spawn()
            .unwrap();
        listener.set_nonblocking(true).unwrap();
        let mut held = None;
        trellis::testing::wait_until("the admitted base read", || match listener.accept() {
            Ok((stream, _)) => {
                held = Some(stream);
                true
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => false,
            Err(error) => panic!("accept the rules diff hook: {error}"),
        });
        let mut held = held.unwrap();
        held.set_nonblocking(false).unwrap();
        let _ = held.set_read_timeout(Some(trellis::testing::HANG_BACKSTOP));
        held.read_exact(&mut [0]).unwrap();
        // Invalidate the admitted base: move its worktree away, then release the read.
        fs::rename(base, base.with_extension("moved")).unwrap();
        held.write_all(&[1]).unwrap();
        trellis::testing::wait_until(name, || child.try_wait().unwrap().is_some());
        Output {
            status: child.wait().unwrap(),
            stdout: fs::read(stdout).unwrap(),
            stderr: fs::read(stderr).unwrap(),
        }
    };
    let diagnostic = held_diff(&base, "diagnostic");
    refused(&diagnostic, "identity_changed");
    // The payload path: a valid base, invalidated the same way, answers no stale result.
    let payload = held_diff(&other, "payload");
    refused(&payload, "identity_changed");
}
