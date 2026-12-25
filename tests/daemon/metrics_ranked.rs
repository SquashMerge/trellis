//! Ranked CLI and independently decoded daemon requests use the same admitted read.
use crate::cli::{FixtureDaemon, command};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::Instant;
use trellis::daemon::{SocketPaths, protocol};
use trellis::store::topology::TopologyRoots;

struct Fixture {
    _temp: tempfile::TempDir,
    _daemon: FixtureDaemon,
    home: PathBuf,
    root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::Builder::new()
            .prefix("rank989-")
            .tempdir_in("/tmp")
            .unwrap();
        let home = temp.path().join("home");
        let root = temp.path().join("source");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(root.join("src")).unwrap();
        git_init(&root);
        fs::write(root.join("package.json"), r#"{"name":"ranked-fixture"}"#).unwrap();
        fs::write(
            root.join("src/a\tquoted\".js"),
            "function complex(a, b) { if (a) { return b; } return a; }\nfunction simple() {}\n",
        )
        .unwrap();
        fs::write(root.join("other.js"), "function other(a) { return a; }\n").unwrap();
        Self {
            _daemon: FixtureDaemon::new(&home),
            _temp: temp,
            home,
            root,
        }
    }

    fn metrics(&self, args: &[&str]) -> Output {
        command(&self.root, &self.home, "metrics")
            .args(args)
            .output()
            .unwrap()
    }

    fn json(&self, args: &[&str]) -> Value {
        let output = self.metrics(&[&["--json"][..], args].concat());
        crate::child::cli_json(&output, "ranked metrics")
    }

    fn index(&self) {
        crate::child::assert_cli_success(
            &command(&self.root, &self.home, "index").output().unwrap(),
            "index",
        );
    }

    fn socket(&self) -> PathBuf {
        let (cache, data) = if cfg!(target_os = "macos") {
            (
                self.home.join("Library/Caches/dev.squashmerge.trellis"),
                self.home
                    .join("Library/Application Support/dev.squashmerge.trellis"),
            )
        } else {
            (
                self.home.join(".cache/trellis"),
                self.home.join(".local/share/trellis"),
            )
        };
        SocketPaths::new(&TopologyRoots::isolated_for_tests(cache, data).data).socket
    }

    fn direct(&self, root: &Path, args: Value) -> Value {
        let mut stream = std::os::unix::net::UnixStream::connect(self.socket()).unwrap();
        let deadline = Instant::now() + trellis::testing::HANG_BACKSTOP;
        protocol::write_preface_until(&mut stream, deadline).unwrap();
        let request = protocol::Request {
            id: 989,
            operation: "metrics".into(),
            payload: json!({"workspace": root, "args": args}),
        };
        protocol::write_frame_until(&mut stream, &request, deadline).unwrap();
        let admitted: protocol::Reply = protocol::read_frame_until(&mut stream, deadline).unwrap();
        assert_eq!(admitted.payload, json!({"admitted": true}));
        loop {
            let reply: protocol::Reply = protocol::read_frame_until(&mut stream, deadline).unwrap();
            assert_eq!(reply.id, 989);
            if reply.payload.get("progress").is_none() {
                return reply.payload;
            }
        }
    }
}

fn assert_failure(output: Output, code: &str) {
    assert!(
        !output.status.success(),
        "unexpected success: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(output.stdout.is_empty(), "partial stdout on failure");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains(code),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn git_init(root: &Path) {
    let output = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git init: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn metrics_ranked_cli_output() {
    let fixture = Fixture::new();
    fixture.index();
    let ordinary = fixture.json(&[]);
    assert_eq!(ordinary["payload"]["aggregate"], "sum");
    assert_eq!(ordinary["payload"]["declarations"], json!([]));
    let all = fixture.json(&["--rank-by", "parameters"]);
    assert!(all["catchingUp"].is_boolean());
    let payload = &all["payload"];
    assert_eq!(payload["metricsVersion"], "metrics:v1");
    assert_eq!(payload["eligibleCount"], 3);
    assert_eq!(payload["crossingCount"], 3);
    assert_eq!(payload["declarations"][0]["name"], "complex");
    assert_eq!(payload["declarations"][0]["value"], 2);
    assert_eq!(payload["min"], Value::Null);
    assert_eq!(payload["role"], "all");
    let pin = format!(
        "{}:{}",
        payload["indexGeneration"].as_str().unwrap(),
        payload["indexRevision"]
    );
    for metric in ["cognitive", "cyclomatic", "loc", "parameters"] {
        let selected = fixture.json(&[
            "--rank-by",
            metric,
            "--pin",
            &pin,
            "--min",
            "1e0",
            "--limit",
            "1.0",
        ]);
        assert_eq!(selected["payload"]["metric"], metric);
        assert_eq!(selected["payload"]["min"], 1);
        assert_eq!(selected["payload"]["eligibleCount"], 3);
        assert_eq!(selected["payload"]["page"]["offset"], 0);
        assert_eq!(
            selected["payload"]["declarations"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }
    let first = fixture.json(&[
        "--rank-by",
        "parameters",
        "--pin",
        &pin,
        "--min",
        "1",
        "--limit",
        "1",
    ]);
    assert_eq!(first["payload"]["crossingCount"], 2);
    assert_eq!(
        first["payload"]["page"],
        json!({"offset":0,"nextOffset":1,"total":2})
    );
    let second = fixture.json(&[
        "--rank-by",
        "parameters",
        "--pin",
        &pin,
        "--min",
        "1",
        "--offset",
        "1",
    ]);
    assert_eq!(second["payload"]["declarations"][0]["name"], "other");
    assert_eq!(
        second["payload"]["page"],
        json!({"offset":1,"nextOffset":null,"total":2})
    );
    let terminal = fixture.json(&[
        "--rank-by",
        "parameters",
        "--pin",
        &pin,
        "--min",
        "1",
        "--offset",
        "2",
    ]);
    assert_eq!(terminal["payload"]["declarations"], json!([]));
    assert_eq!(terminal["payload"]["crossingCount"], 2);
    let source_set = payload["declarations"][0]["sourceSetId"].as_str().unwrap();
    let app = fixture.json(&[
        "--rank-by",
        "parameters",
        "--app",
        "ranked-fixture",
        "--pin",
        &pin,
    ]);
    assert_eq!(app["payload"]["app"], "ranked-fixture");
    assert_eq!(app["payload"]["declarations"], payload["declarations"]);
    assert_eq!(app["payload"]["eligibleCount"], 3);
    let tests = fixture.json(&["--rank-by", "parameters", "--role", "test", "--pin", &pin]);
    assert_eq!(tests["payload"]["role"], "test");
    assert_eq!(tests["payload"]["eligibleCount"], 0);
    let directory = fixture.json(&[
        "--rank-by",
        "parameters",
        "--scope",
        "directory",
        "--source-set-id",
        source_set,
        "--path",
        "src",
        "--pin",
        &pin,
    ]);
    assert_eq!(directory["payload"]["eligibleCount"], 2);
    assert_eq!(directory["payload"]["path"], "src");
    let text = fixture.metrics(&[
        "--rank-by",
        "parameters",
        "--pin",
        &pin,
        "--min",
        "1",
        "--limit",
        "1",
    ]);
    crate::child::assert_cli_success(&text, "ranked text");
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(text.starts_with(&format!("metrics {pin} metric=")));
    assert!(text.contains("metric=\"parameters\" scope=\"revision\""));
    assert!(text.contains("eligibleCount=3 crossingCount=2"));
    assert!(text.contains("page offset=0 returned=1 next=1 total=2"));
    assert!(text.contains("partialFiles=[]"));
    let row = text.lines().find(|line| line.starts_with("2\t")).unwrap();
    let cells: Vec<_> = row.split('\t').collect();
    assert_eq!(cells.len(), 9);
    for cell in &cells[1..] {
        serde_json::from_str::<Value>(cell).unwrap();
    }
    assert_eq!(
        serde_json::from_str::<String>(cells[3]).unwrap(),
        "src/a\tquoted\".js"
    );
    assert_eq!(
        serde_json::from_str::<Value>(cells[4]).unwrap(),
        payload["declarations"][0]["range"]
    );
    assert!(
        String::from_utf8(fixture.metrics(&[]).stdout)
            .unwrap()
            .contains("(revision, sum, role=all, catchingUp=")
    );
}

/// Pages of a threshold crossing are the whole ranking's rows, with ties in a stable order.
#[test]
fn metrics_ranked_pages_continue_the_whole_ranking() {
    let fixture = Fixture::new();
    fs::write(
        fixture.root.join("ties.js"),
        "function beta(x) { if (x) return 1; return 0; }\n\
         function alpha(x) { if (x) return 1; return 0; }\n",
    )
    .unwrap();
    fixture.index();
    for metric in ["cognitive", "cyclomatic", "loc", "parameters"] {
        let all = fixture.json(&["--rank-by", metric])["payload"].clone();
        let pin = format!(
            "{}:{}",
            all["indexGeneration"].as_str().unwrap(),
            all["indexRevision"]
        );
        let rows = all["declarations"].as_array().unwrap();
        assert_eq!(rows.len(), 5, "{all}");
        let value = |row: &Value| row["value"].as_u64().unwrap();
        assert!(
            rows.windows(2)
                .all(|pair| value(&pair[0]) >= value(&pair[1]))
        );
        let ties: Vec<_> = rows
            .iter()
            .filter_map(|row| row["name"].as_str())
            .filter(|name| ["alpha", "beta"].contains(name))
            .collect();
        assert_eq!(
            ties,
            ["beta", "alpha"],
            "{metric}: equal values keep source order"
        );
        let least = value(rows.iter().find(|row| row["name"] == "alpha").unwrap());
        let crossing: Vec<_> = rows
            .iter()
            .filter(|row| value(row) >= least)
            .cloned()
            .collect();
        let least = least.to_string();
        let mut paged = Vec::new();
        for offset in 0..crossing.len() {
            let page = fixture.json(&[
                "--rank-by",
                metric,
                "--pin",
                &pin,
                "--min",
                &least,
                "--limit",
                "1",
                "--offset",
                &offset.to_string(),
            ])["payload"]
                .clone();
            assert_eq!(page["eligibleCount"], 5);
            assert_eq!(page["page"]["total"], crossing.len());
            paged.extend(page["declarations"].as_array().unwrap().iter().cloned());
        }
        assert_eq!(paged, crossing, "{metric}");
        let above = (value(&rows[0]) + 1).to_string();
        let none = fixture.json(&["--rank-by", metric, "--min", &above])["payload"].clone();
        assert_eq!(none["crossingCount"], 0);
        assert_eq!(none["declarations"], json!([]));
    }
}

/// #989: `--app` takes a name two apps share, a manifest path or an authored app, and at an
/// older pin the apps that revision had.
#[test]
fn metrics_ranked_apps_are_the_pins() {
    let fixture = Fixture::new();
    for (path, text) in [
        ("one/package.json", r#"{"name":"shared"}"#),
        ("one/a.js", "function a(x) { return x; }\n"),
        ("two/package.json", r#"{"name":"shared"}"#),
        ("two/b.js", "function b() {}\n"),
        ("zero/empty.js", "const noCallable = 1;\n"),
    ] {
        let path = fixture.root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    fixture.index();
    let app = |app: &str, more: &[&str]| {
        fixture.json(&[&["--rank-by", "parameters", "--app", app][..], more].concat())["payload"]
            .clone()
    };
    let shared = app("shared", &[]);
    assert_eq!(shared["eligibleCount"], 2, "{shared}");
    let one = app("one/package.json", &[]);
    assert_eq!(one["eligibleCount"], 1, "{one}");
    assert_eq!(one["declarations"][0]["path"], "one/a.js");
    let pin = format!(
        "{}:{}",
        shared["indexGeneration"].as_str().unwrap(),
        shared["indexRevision"]
    );

    fs::create_dir_all(fixture.root.join(".trellis")).unwrap();
    let rules = fixture.root.join(".trellis/rules.toml");
    fs::write(
        &rules,
        "version = 1\n[apps.empty]\nroots = [\"zero\"]\n[apps.authored]\nroots = [\"one\"]\n",
    )
    .unwrap();
    assert_eq!(app("empty", &[])["eligibleCount"], 0);
    assert_eq!(app("authored", &[])["eligibleCount"], 1);

    fs::remove_file(&rules).unwrap();
    for (path, name) in [("one", "renamed"), ("two", "other")] {
        fs::write(
            fixture.root.join(path).join("package.json"),
            json!({"name":name}).to_string(),
        )
        .unwrap();
    }
    fixture.index();
    assert_eq!(app("shared", &["--pin", &pin]), shared);
    assert_failure(
        fixture.metrics(&["--rank-by", "parameters", "--app", "shared"]),
        "not_found",
    );
}

#[test]
fn metrics_ranked_cli_validation() {
    let fixture = Fixture::new();
    let cases: &[&[&str]] = &[
        &["--min", "1"],
        &["--limit", "1"],
        &["--offset", "0"],
        &["--app", "web"],
        &["--rank-by", "loc", "--aggregate", "sum"],
        &["--rank-by", "loc", "--metrics", "loc"],
        &["--rank-by", "loc", "--language", "javascript"],
        &["--rank-by", "loc", "--sid", "bad"],
        &["--rank-by", "loc", "--scope", "file"],
        &["--rank-by", "loc", "--scope", "declaration"],
        &["--rank-by", "unknown"],
        &["--rank-by", "loc", "--role", "unknown"],
        &["--rank-by", "loc", "--path", "src"],
        &["--rank-by", "loc", "--scope", "directory"],
        &["--rank-by", "loc", "--pin", "bad:1"],
        &["--rank-by", "loc", "--pin", "bad:1e0"],
        &["--rank-by", "loc", "--limit", "0"],
        &["--rank-by", "loc", "--limit", "51"],
        &["--rank-by", "loc", "--offset", "1"],
    ];
    for args in cases {
        assert_failure(fixture.metrics(args), "invalid_argument");
    }
    for flag in ["--min", "--limit", "--offset"] {
        for value in [
            "null",
            "true",
            "\"1\"",
            "-1",
            "1.5",
            "9007199254740992",
            "1e100",
        ] {
            assert_failure(
                fixture.metrics(&["--rank-by", "loc", flag, value]),
                "invalid_argument",
            );
        }
    }
    assert!(
        !fixture.home.join("auto-daemon.pid").exists(),
        "invalid CLI started daemon"
    );
    assert!(
        !fixture.root.join(".git/trellis/workspace-id").exists(),
        "invalid CLI attached marker"
    );
}

#[test]
fn metrics_ranked_invalid_before_activation() {
    let fixture = Fixture::new();
    fixture.index();
    let fresh = fixture._temp.path().join("fresh");
    fs::create_dir(&fresh).unwrap();
    git_init(&fresh);
    fs::write(fresh.join("a.js"), "function fresh() {}\n").unwrap();
    let mut cases = vec![
        json!({"rankBy":null}),
        json!({"rankBy":true}),
        json!({"rankBy":"bad"}),
        json!({"rankBy":"loc","aggregate":"sum"}),
        json!({"rankBy":"loc","metrics":["loc"]}),
        json!({"rankBy":"loc","language":"javascript"}),
        json!({"rankBy":"loc","sid":"bad"}),
        json!({"rankBy":"loc","scope":"file"}),
        json!({"rankBy":"loc","limit":51}),
        json!({"scope":"revision","aggregate":"sum","min":1}),
    ];
    for key in [
        "scope",
        "role",
        "app",
        "sourceSetId",
        "path",
        "pin",
        "min",
        "limit",
        "offset",
    ] {
        let mut args = json!({"rankBy":"loc"});
        args[key] = Value::Null;
        cases.push(args);
    }
    for args in cases {
        let reply = fixture.direct(&fresh, args.clone());
        assert!(
            reply["error"]
                .as_str()
                .unwrap()
                .contains("invalid_argument"),
            "{args}: {reply}"
        );
        assert!(reply.get("result").is_none());
        assert!(
            !fresh.join(".git/trellis/workspace-id").exists(),
            "invalid request attached marker: {args}"
        );
    }
    // The same fresh checkout is usable: the negative cases did not poison admission.
    let accepted = fixture.direct(&fresh, json!({"rankBy":"loc","min":1.0,"limit":1e0}));
    assert_eq!(
        accepted["result"]["payload"]["eligibleCount"], 1,
        "{accepted}"
    );
    assert!(fresh.join(".git/trellis/workspace-id").exists());
}

#[test]
fn metrics_ranked_fences_and_failures() {
    let fixture = Fixture::new();
    let limit_file = fixture._temp.path().join("limit");
    let threshold_file = fixture._temp.path().join("threshold");
    let deadline_file = fixture._temp.path().join("deadline");
    let hit = fixture._temp.path().join("hit");
    let indexed = command(&fixture.root, &fixture.home, "index")
        .env("TRELLIS_TEST_METRICS_LIMIT_FILE", &limit_file)
        .env(
            "TRELLIS_TEST_METRICS_SERIALIZE_DELAY_AT_BYTES_FILE",
            &threshold_file,
        )
        .env("TRELLIS_TEST_METRICS_SERIALIZE_DELAY_MS", "2000")
        .env("TRELLIS_TEST_METRICS_SERIALIZE_HIT_FILE", &hit)
        .env("TRELLIS_TEST_METRICS_WORK_DEADLINE_MS", "500")
        .env(
            "TRELLIS_TEST_METRICS_FILE_WORK_DEADLINE_MS_FILE",
            &deadline_file,
        )
        .output()
        .unwrap();
    crate::child::assert_cli_success(&indexed, "index with hooks");
    let all = fixture.json(&["--rank-by", "parameters"]);
    let payload = &all["payload"];
    let pin = format!(
        "{}:{}",
        payload["indexGeneration"].as_str().unwrap(),
        payload["indexRevision"]
    );
    assert_failure(
        fixture.metrics(&["--rank-by", "parameters", "--pin", &pin, "--offset", "4"]),
        "range_too_large",
    );
    let missing = fixture.metrics(&["--rank-by", "parameters", "--app", "not-an-app"]);
    assert_failure(missing, "not_found");
    let future = format!(
        "{}:{}",
        payload["indexGeneration"].as_str().unwrap(),
        payload["indexRevision"].as_u64().unwrap() + 100
    );
    assert_failure(
        fixture.metrics(&["--rank-by", "parameters", "--pin", &future]),
        "revision",
    );
    fs::write(
        fixture.root.join("other.js"),
        "function changed(a,b,c) { return a; }\n",
    )
    .unwrap();
    fixture.index();
    let retained = fixture.json(&["--rank-by", "parameters", "--pin", &pin]);
    assert_eq!(retained["payload"], *payload, "retained pin used head rows");
    fs::write(&limit_file, "80").unwrap();
    assert_failure(
        fixture.metrics(&["--rank-by", "parameters"]),
        "response_too_large",
    );
    fs::remove_file(&limit_file).unwrap();
    fs::write(&threshold_file, "1").unwrap();
    assert_failure(
        fixture.metrics(&["--rank-by", "parameters"]),
        "deadline_exceeded",
    );
    assert_eq!(fs::read(&hit).unwrap(), b"serialize");
    fs::remove_file(&threshold_file).unwrap();
    assert_eq!(
        fixture.json(&["--rank-by", "parameters", "--pin", &pin])["payload"],
        *payload
    );
    fs::create_dir_all(fixture.root.join(".trellis")).unwrap();
    fs::write(fixture.root.join(".trellis/rules.toml"), "invalid rules [").unwrap();
    assert_eq!(
        fixture.json(&["--rank-by", "parameters", "--pin", &pin])["payload"],
        *payload
    );
    assert_failure(
        fixture.metrics(&["--rank-by", "parameters", "--app", "ranked-fixture"]),
        "invalid_rules",
    );
}

#[test]
fn metrics_ranked_root_fence() {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixListener;
    use std::process::Stdio;

    let fixture = Fixture::new();
    let socket = fixture.home.join("read.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let indexed = command(&fixture.root, &fixture.home, "index")
        .env("TRELLIS_TEST_CLI_READ_CONTENTION_SOCKET", &socket)
        .output()
        .unwrap();
    crate::child::assert_cli_success(&indexed, "index with read hook");
    let stdout = fixture._temp.path().join("stdout");
    let stderr = fixture._temp.path().join("stderr");
    let mut child = command(&fixture.root, &fixture.home, "metrics")
        .args(["--rank-by", "loc", "--json"])
        .stdout(Stdio::from(fs::File::create(&stdout).unwrap()))
        .stderr(Stdio::from(fs::File::create(&stderr).unwrap()))
        .spawn()
        .unwrap();
    let mut gate = trellis::testing::accept_within_backstop(&listener);
    gate.set_read_timeout(Some(trellis::testing::HANG_BACKSTOP))
        .unwrap();
    let mut signal = [0];
    gate.read_exact(&mut signal).unwrap();
    assert_eq!(signal, *b"R");
    let moved = fixture._temp.path().join("moved");
    fs::rename(&fixture.root, &moved).unwrap();
    gate.write_all(&[1]).unwrap();
    let mut status = None;
    trellis::testing::wait_until("ranked root fence reply", || {
        status = child.try_wait().unwrap();
        status.is_some()
    });
    fs::rename(&moved, &fixture.root).unwrap();
    assert_failure(
        Output {
            status: status.unwrap(),
            stdout: fs::read(stdout).unwrap(),
            stderr: fs::read(stderr).unwrap(),
        },
        "root_changed",
    );
}
