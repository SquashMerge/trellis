#![cfg(feature = "test-support")]
//! Cross-adapter proof: real CLI JSON and native MCP reads of one retained pin.
use crate::mcp_protocol::{modern, tool, validate_structured_content};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc::{self, Receiver},
};

struct Fixture {
    home: tempfile::TempDir,
    root: PathBuf,
    mcp: Option<Child>,
    input: Option<ChildStdin>,
    replies: Option<Receiver<Value>>,
    next_id: u64,
    envelopes: Vec<Value>,
}

impl Fixture {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("checkout");
        fs::create_dir_all(root.join("one/nested")).unwrap();
        fs::create_dir_all(root.join("two")).unwrap();
        let git = Command::new("git")
            .args(["init", "-q"])
            .current_dir(&root)
            .output()
            .unwrap();
        crate::child::assert_cli_success(&git, "git init");
        fs::write(root.join("one/package.json"), r#"{"name":"shared"}"#).unwrap();
        fs::write(root.join("two/package.json"), r#"{"name":"shared"}"#).unwrap();
        fs::write(
            root.join("one/a.js"),
            "function alpha(x) { if (x) return 1; return 0; }\n\
             function beta(x) { if (x) return 1; return 0; }\n\
             function zero() {}\n",
        )
        .unwrap();
        fs::write(
            root.join("one/nested/b.js"),
            "function nested(a, b) { return a + b; }\n",
        )
        .unwrap();
        fs::write(
            root.join("two/c.js"),
            "function outside(x) { if (x) return 1; return 0; }\n",
        )
        .unwrap();
        let mut fixture = Self {
            home,
            root,
            mcp: None,
            input: None,
            replies: None,
            next_id: 0,
            envelopes: Vec::new(),
        };
        let indexed = fixture.command("index").output().unwrap();
        crate::child::assert_cli_success(&indexed, "index parity fixture");
        let stderr = fs::File::create(fixture.home.path().join("mcp.log")).unwrap();
        let mut mcp = fixture
            .command("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(stderr)
            .spawn()
            .unwrap();
        fixture.input = mcp.stdin.take();
        let stdout = mcp.stdout.take().unwrap();
        let (tx, rx) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let value = serde_json::from_str(&line.unwrap()).unwrap();
                if tx.send(value).is_err() {
                    break;
                }
            }
        });
        fixture.mcp = Some(mcp);
        fixture.replies = Some(rx);
        fixture
    }

    fn command(&self, operation: &str) -> Command {
        let mut command = trellis::testing::owned(Command::new(env!("CARGO_BIN_EXE_trellis")));
        command
            .arg(operation)
            .arg("--workspace")
            .arg(&self.root)
            .current_dir(&self.root)
            .env("HOME", self.home.path())
            .env("XDG_CACHE_HOME", self.home.path().join("cache"))
            .env("XDG_DATA_HOME", self.home.path().join("data"))
            .env("TRELLIS_SEARCH_BACKEND", "cpu")
            .env(
                "TRELLIS_TEST_DAEMON_PID_FILE",
                self.home.path().join("auto-daemon.pid"),
            )
            .env(
                crate::child::DAEMON_STDERR,
                self.home.path().join("daemon.log"),
            );
        command
    }

    fn cli(&self, args: &Value, pin: Option<&Value>) -> Value {
        let mut command = self.command("metrics");
        command.arg("--json");
        for (key, flag) in [
            ("metric", "--rank-by"),
            ("scope", "--scope"),
            ("app", "--app"),
            ("sourceSetId", "--source-set-id"),
            ("path", "--path"),
            ("role", "--role"),
            ("min", "--min"),
            ("limit", "--limit"),
            ("offset", "--offset"),
        ] {
            if let Some(value) = args.get(key) {
                command.arg(flag).arg(
                    value
                        .as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| value.to_string()),
                );
            }
        }
        if let Some(pin) = pin {
            command.arg("--pin").arg(format!(
                "{}:{}",
                pin["indexGeneration"].as_str().unwrap(),
                pin["indexRevision"]
            ));
        }
        let output = command.output().unwrap();
        let wrapper = crate::child::cli_json_with(
            &output,
            "ranked CLI parity",
            Some(&self.home.path().join("daemon.log")),
        );
        assert!(wrapper["catchingUp"].is_boolean());
        wrapper["payload"].clone()
    }

    fn compare(&mut self, args: &Value, pin: &Value) -> Value {
        let cli = self.cli(args, Some(pin));
        let mut arguments = args.clone();
        arguments["schemaVersion"] = json!(1);
        arguments["expectedBasis"] = pin.clone();
        self.next_id += 1;
        writeln!(
            self.input.as_mut().unwrap(),
            "{}",
            modern(
                json!(self.next_id),
                "tools/call",
                json!({"name":"trellis_metrics","arguments":arguments}),
            )
        )
        .unwrap();
        let reply = self
            .replies
            .as_ref()
            .unwrap()
            .recv_timeout(trellis::testing::HANG_BACKSTOP)
            .unwrap();
        tool(&reply, None, true);
        let envelope = &reply["result"]["structuredContent"];
        assert_eq!(&envelope["evidenceBasis"], pin);
        assert_eq!(envelope["truncated"], false);
        assert_eq!(envelope["truncationReason"], Value::Null);
        let data = &envelope["data"];
        let emitted = data["declarations"].as_array().unwrap();
        let requested = cli["declarations"].as_array().unwrap();
        assert!(emitted.len() <= requested.len());
        assert_eq!(emitted, &requested[..emitted.len()]);
        assert!(!emitted.is_empty() || requested.is_empty());
        let mut expected = cli.clone();
        expected["declarations"] = json!(emitted);
        let next = cli["page"]["offset"].as_u64().unwrap() + emitted.len() as u64;
        expected["page"]["nextOffset"] = if next < cli["crossingCount"].as_u64().unwrap() {
            json!(next)
        } else {
            Value::Null
        };
        assert_eq!(data, &expected, "only the fitted prefix may differ");
        self.envelopes
            .push(json!({"name":"trellis_metrics","structuredContent":envelope}));
        data.clone()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.input.take();
        if let Some(mut child) = self.mcp.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = trellis::testing::signal_daemon_marker(
            &self.home.path().join("auto-daemon.pid"),
            libc::SIGTERM,
        );
    }
}

#[test]
fn metrics_ranked_cli_parity() {
    let mut fixture = Fixture::new();
    let initial = fixture.cli(&json!({"metric":"parameters"}), None);
    let pin = json!({
        "indexGeneration":initial["indexGeneration"],
        "indexRevision":initial["indexRevision"],
    });
    let source_set = initial["declarations"][0]["sourceSetId"].clone();
    for metric in ["cognitive", "cyclomatic", "loc", "parameters"] {
        for (selectors, eligible) in [
            (json!({}), 5),
            (json!({"app":"shared"}), 5),
            (json!({"app":"one/package.json"}), 4),
            (
                json!({"scope":"directory","sourceSetId":source_set,"path":"one"}),
                4,
            ),
        ] {
            let mut args = selectors;
            args["metric"] = json!(metric);
            args["limit"] = json!(50);
            let all = fixture.compare(&args, &pin);
            assert_eq!(all["eligibleCount"], eligible);
            assert_eq!(all["crossingCount"], eligible);
            let rows = all["declarations"].as_array().unwrap();
            assert_eq!(rows.len(), eligible as usize);
            assert!(rows.windows(2).all(|pair| {
                pair[0]["value"].as_u64().unwrap() >= pair[1]["value"].as_u64().unwrap()
            }));
            let tied: Vec<_> = rows
                .iter()
                .filter_map(|row| {
                    row["name"]
                        .as_str()
                        .filter(|name| matches!(*name, "alpha" | "beta"))
                })
                .collect();
            assert_eq!(tied, ["alpha", "beta"]);
            let maximum = rows[0]["value"].as_u64().unwrap();
            let threshold = rows.iter().find(|row| row["name"] == "alpha").unwrap()["value"]
                .as_u64()
                .unwrap();
            args["min"] = json!(threshold);
            let crossing: Vec<_> = rows
                .iter()
                .filter(|row| row["value"].as_u64().unwrap() >= threshold)
                .cloned()
                .collect();
            assert!(
                crossing.len() >= 2,
                "threshold equality must retain both ties"
            );
            args["limit"] = json!(1);
            let mut offset = 0;
            let mut collected = Vec::new();
            loop {
                args["offset"] = json!(offset);
                let page = fixture.compare(&args, &pin);
                assert_eq!(page["eligibleCount"], eligible);
                assert_eq!(page["crossingCount"], crossing.len());
                assert_eq!(page["page"]["total"], crossing.len());
                assert_eq!(page["page"]["offset"], offset);
                collected.extend(page["declarations"].as_array().unwrap().iter().cloned());
                match page["page"]["nextOffset"].as_u64() {
                    Some(next) => {
                        assert!(next > offset);
                        offset = next;
                    }
                    None => break,
                }
            }
            assert_eq!(collected, crossing);
            args["offset"] = json!(crossing.len());
            let terminal = fixture.compare(&args, &pin);
            assert_eq!(terminal["declarations"], json!([]));
            assert_eq!(terminal["page"]["nextOffset"], Value::Null);
            args["offset"] = json!(0);
            args["min"] = json!(maximum + 1);
            let empty = fixture.compare(&args, &pin);
            assert_eq!(empty["eligibleCount"], eligible);
            assert_eq!(empty["crossingCount"], 0);
            assert_eq!(empty["declarations"], json!([]));
        }
    }
    validate_structured_content(&fixture.envelopes);
}
