//! A SCIP writer error fails the use (#1521 review): the driver answers `error` and exits, so
//! Trellis falls back to the batch command, in a delta and in a full emission alike, even when
//! another document of the same transaction was written. Built only with `fault-injection`,
//! which makes the writer fail on a module whose text holds the marker.
#![cfg(feature = "fault-injection")]

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdout, Command, Stdio};

const MARKER: &str = "# TRELLIS_DRIVER_WRITE_FAULT\n";

struct Driver {
    child: Child,
    output: BufReader<ChildStdout>,
}

impl Driver {
    fn start(worktree: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_trellis-pyrefly-driver"))
            .args(["--driver-sha256", "test", "--"])
            .args(["--config", "pyproject.toml", "--skip-interpreter-query"])
            .args([
                "--disable-search-path-heuristics=true",
                "--search-path",
                ".",
            ])
            .current_dir(worktree)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("start the driver");
        let output = BufReader::new(child.stdout.take().unwrap());
        let mut driver = Self { child, output };
        assert_eq!(driver.read()["type"], "ready");
        driver
    }

    fn read(&mut self) -> Value {
        let mut line = String::new();
        self.output.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or_else(|_| panic!("a reply line: {line:?}"))
    }

    fn request(&mut self, value: Value) -> Value {
        let input = self.child.stdin.as_mut().unwrap();
        writeln!(input, "{value}").unwrap();
        input.flush().unwrap();
        self.read()
    }

    /// The driver ended with exit code 2, as it does after an `error` reply.
    fn exited_failing(mut self) {
        let status = self.child.wait().unwrap();
        assert_eq!(status.code(), Some(2));
    }
}

fn request(op: &str, id: &str, revision: &str, changed: &[&str]) -> Value {
    let mut value = json!({
        "v": 1, "id": id, "op": op, "revision": revision, "projectRoot": "file:///w",
        "output": format!("out/{id}.scip"), "changed": changed, "added": [], "deleted": [],
    });
    if op == "delta" {
        value["from"] = json!("r1");
        value["base"] = json!("r1");
    }
    value
}

fn project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let worktree = dir.path().join("worktree");
    std::fs::create_dir_all(&worktree).unwrap();
    std::fs::create_dir_all(dir.path().join("out")).unwrap();
    std::fs::write(worktree.join("pyproject.toml"), "[project]\nname = \"p\"\n").unwrap();
    std::fs::write(
        worktree.join("a.py"),
        "from b import value\n\nTOTAL = value()\n",
    )
    .unwrap();
    std::fs::write(worktree.join("b.py"), "def value() -> int:\n    return 1\n").unwrap();
    // Unrelated, so a delta does not affect every document.
    std::fs::write(worktree.join("c.py"), "OTHER = 2\n").unwrap();
    dir
}

#[test]
fn a_writer_error_fails_a_delta_that_wrote_another_document() {
    let dir = project();
    let worktree = dir.path().join("worktree");
    let mut driver = Driver::start(&worktree);
    let full = driver.request(request("full", "f1", "r1", &[]));
    assert_eq!(
        (&full["type"], &full["mode"]),
        (&json!("done"), &json!("full"))
    );
    // b.py's document fails; a.py, which reads it, is written.
    std::fs::write(
        worktree.join("b.py"),
        format!("{MARKER}def value() -> str:\n    return \"1\"\n"),
    )
    .unwrap();
    std::fs::write(
        worktree.join("a.py"),
        "from b import value\n\nTOTAL = value() + \"\"\n",
    )
    .unwrap();
    let reply = driver.request(request("delta", "d1", "r2", &["a.py", "b.py"]));
    assert_eq!(reply["type"], "error", "{reply}");
    assert_eq!(reply["id"], "d1");
    assert!(!dir.path().join("out/d1.scip").exists());
    driver.exited_failing();
}

#[test]
fn a_writer_error_fails_a_full_emission() {
    let dir = project();
    let worktree = dir.path().join("worktree");
    std::fs::write(
        worktree.join("b.py"),
        format!("{MARKER}def value() -> int:\n    return 1\n"),
    )
    .unwrap();
    let mut driver = Driver::start(&worktree);
    let reply = driver.request(request("full", "f1", "r1", &[]));
    assert_eq!(reply["type"], "error", "{reply}");
    assert!(!dir.path().join("out/f1.scip").exists());
    driver.exited_failing();
}

#[test]
fn without_the_marker_both_succeed() {
    let dir = project();
    let worktree = dir.path().join("worktree");
    let mut driver = Driver::start(&worktree);
    let full = driver.request(request("full", "f1", "r1", &[]));
    assert_eq!(full["type"], "done", "{full}");
    std::fs::write(
        worktree.join("b.py"),
        "def value() -> str:\n    return \"1\"\n",
    )
    .unwrap();
    let delta = driver.request(request("delta", "d1", "r2", &["b.py"]));
    assert_eq!(
        (&delta["type"], &delta["mode"]),
        (&json!("done"), &json!("delta")),
        "{delta}"
    );
    assert!(dir.path().join("out/d1.scip").exists());
}
