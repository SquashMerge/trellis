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
            .arg("--classic-tools")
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

pub(super) async fn explore_checkout() -> crate::explore_catalog::Checkout {
    crate::explore_catalog::Checkout::with_files(&[
        ("one/package.json", r#"{"name":"shared"}"#),
        ("two/package.json", r#"{"name":"shared"}"#),
        ("one/a.js", "function nested(x) { if (x) { if (x > 1) { if (x > 2) return 3; } } return 0; }\n"),
        ("one/b.js", "function branches(x) { if (x) x++; if (x) x++; if (x) x++; if (x) x++; if (x) x++; return x; }\n"),
        ("one/nested/long.js", "function long() {\n let x = 0;\n x++;\n x++;\n x++;\n x++;\n x++;\n x++;\n return x;\n}\n"),
        ("two/params.js", "function many(a, b, c, d, e) { return a; }\n"),
        ("two/anon.js", "const callback = x => { if (x) return x; return 0; };\n"),
        ("two/ties.js", "function alpha() {}\nfunction beta() {}\nfunction zero() {}\n"),
        ("one/bad.js", "function recovered(x) { if (x) return 1; return 0; }\nconst broken = ;\n"),
        ("two/bad-empty.js", "const broken = ;\n"),
        (".trellis/rules.toml", "version = 1\n[layers.local]\nshared = true\npaths = ['one/**']\n[layers.other]\nshared = true\npaths = ['two/**']\n"),
    ]).await
}

fn legacy_rows(rows: &[Value]) -> Vec<Value> {
    rows.iter()
        .map(|row| {
            let mut row = row.clone();
            for score in ["cognitive", "cyclomatic", "loc", "parameters"] {
                row.as_object_mut().unwrap().remove(score);
            }
            row
        })
        .collect()
}

fn scan_metrics(
    session: &mut crate::explore_catalog::Session,
    mut args: Value,
) -> (Vec<Value>, Value) {
    let mut result = Vec::new();
    let mut metadata = None;
    let mut offset = 0;
    loop {
        args["offset"] = json!(offset);
        let answer = session.explore(args.clone());
        crate::explore_catalog::success(&answer);
        assert_eq!(answer["basis"], args["expectedBasis"]);
        assert_eq!(answer["partial"], true);
        let section = crate::explore_catalog::section(&answer, "metrics");
        assert!(crate::explore_catalog::codes(&answer).contains(&"syntaxOnly"));
        assert!(section["meta"]["metrics"].get("completeness").is_none());
        if let Some(metadata) = &metadata {
            assert_eq!(metadata, &section["meta"]["metrics"]);
        } else {
            metadata = Some(section["meta"]["metrics"].clone());
        }
        result.extend(crate::explore_catalog::rows(section, "metric"));
        match section["page"]["nextOffset"].as_u64() {
            Some(next) => {
                assert!(next > offset);
                offset = next;
            }
            None => {
                assert_eq!(section["page"]["total"], result.len());
                break;
            }
        }
    }
    (result, metadata.unwrap())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_metrics_1775_rankings_and_scopes() {
    let checkout = explore_checkout().await;
    let mut explore = checkout.session(trellis::mcp::catalog::ToolSet::Default);
    let answer = explore.explore(json!({"schemaVersion":1,"target":".","kind":"workspace",
        "aspects":["metrics"]}));
    crate::explore_catalog::success(&answer);
    assert_eq!(
        crate::explore_catalog::section(&answer, "metrics")["meta"]["metrics"]["metric"],
        "cognitive"
    );
    let basis = answer["basis"].clone();
    let mut classic = checkout.session(trellis::mcp::catalog::ToolSet::Classic);
    for (metric, winner) in [
        ("cognitive", "nested"),
        ("cyclomatic", "branches"),
        ("loc", "long"),
        ("parameters", "many"),
    ] {
        let revision = classic.ask(
            "trellis_metrics",
            json!({"schemaVersion":1,
            "metric":metric,"limit":50,"expectedBasis":basis}),
        );
        assert!(revision.get("error").is_none(), "{revision}");
        let all = revision["data"]["declarations"].as_array().unwrap();
        assert_eq!(all[0]["name"], winner);
        let ties: Vec<_> = all
            .iter()
            .filter_map(|row| {
                row["name"]
                    .as_str()
                    .filter(|name| matches!(*name, "alpha" | "beta"))
            })
            .collect();
        assert_eq!(ties, ["alpha", "beta"]);
        assert!(
            all.iter()
                .any(|row| row["name"] == "zero" && (metric != "parameters" || row["value"] == 0))
        );
        for (target, kind) in [
            (".", "workspace"),
            ("one", "directory"),
            ("one/package.json", "app"),
        ] {
            let in_member = |path: &str| kind == "workspace" || path.starts_with("one/");
            if kind != "workspace" {
                let mut args =
                    json!({"schemaVersion":1,"metric":metric,"limit":50,"expectedBasis":basis});
                if kind == "app" {
                    args["app"] = json!(target);
                } else {
                    args["scope"] = json!("directory");
                    args["sourceSetId"] = all[0]["sourceSetId"].clone();
                    args["path"] = json!(target);
                }
                let direct = classic.ask("trellis_metrics", args);
                assert!(direct.get("error").is_none(), "{direct}");
                assert_eq!(
                    direct["data"]["declarations"],
                    json!(
                        all.iter()
                            .filter(|row| in_member(row["path"].as_str().unwrap()))
                            .collect::<Vec<_>>()
                    )
                );
            }
            for paths in [
                json!([]),
                json!(["one/nested/**", "two/**"]),
                json!(["absent/**"]),
            ] {
                let in_scope = |path: &str| {
                    paths.as_array().unwrap().is_empty()
                        || (paths[0] == "one/nested/**"
                            && (path.starts_with("one/nested/") || path.starts_with("two/")))
                };
                let expected: Vec<_> = all
                    .iter()
                    .filter(|row| {
                        let path = row["path"].as_str().unwrap();
                        in_member(path) && in_scope(path)
                    })
                    .cloned()
                    .collect();
                let (actual, meta) = scan_metrics(
                    &mut explore,
                    json!({"schemaVersion":1,
                    "target":target,"kind":kind,"aspects":["metrics"],"metric":metric,
                    "paths":paths,"detail":"full","expectedBasis":basis,"limit":2}),
                );
                assert_eq!(legacy_rows(&actual), expected, "{metric} {kind} {paths}");
                let partial: Vec<_> = revision["data"]["partialFiles"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|row| {
                        let path = row["path"].as_str().unwrap();
                        in_member(path) && in_scope(path)
                    })
                    .cloned()
                    .collect();
                assert_eq!(
                    meta,
                    json!({"metricsVersion":"metrics:v1","metric":metric,
                    "eligibleCount":expected.len(),"partialFileCount":partial.len(),"partialFiles":partial})
                );
            }
        }
    }
    let ambiguous = explore.explore(json!({"schemaVersion":1,"target":"shared","kind":"app",
        "aspects":["metrics"]}));
    crate::explore_catalog::success(&ambiguous);
    assert_eq!(ambiguous["data"]["candidates"].as_array().unwrap().len(), 2);
    assert_eq!(ambiguous["data"]["sections"], json!([]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_metrics_1775_file_and_layer_populations() {
    let checkout = explore_checkout().await;
    let mut classic = checkout.session(trellis::mcp::catalog::ToolSet::Classic);
    let mut explore = checkout.session(trellis::mcp::catalog::ToolSet::Default);
    let pin =
        classic.ask("trellis_workspace_describe", json!({"schemaVersion":1}))["evidenceBasis"]
            .clone();
    for metric in ["cognitive", "cyclomatic", "loc", "parameters"] {
        let revision = classic.ask(
            "trellis_metrics",
            json!({"schemaVersion":1,"metric":metric,
            "expectedBasis":pin,"limit":50}),
        );
        for (target, kind) in [("one/a.js", "file"), ("local", "layer")] {
            for paths in [json!([]), json!(["one/a.js"]), json!(["two/**"])] {
                let expected: Vec<_> = revision["data"]["declarations"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|row| {
                        let path = row["path"].as_str().unwrap();
                        (if kind == "file" {
                            path == target
                        } else {
                            path.starts_with("one/")
                        }) && (paths.as_array().unwrap().is_empty()
                            || (paths[0] == "one/a.js" && path == "one/a.js"))
                    })
                    .cloned()
                    .collect();
                let (actual, meta) = scan_metrics(
                    &mut explore,
                    json!({"schemaVersion":1,
                    "target":target,"kind":kind,"aspects":["metrics"],"metric":metric,
                    "detail":"full","expectedBasis":pin,"paths":paths,"limit":1}),
                );
                assert_eq!(legacy_rows(&actual), expected, "{metric} {kind} {paths}");
                assert_eq!(meta["eligibleCount"], expected.len());
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_metrics_1775_details_counts_and_partial_files() {
    use trellis::mcp::catalog::{OutputSchemas, ToolSet, advertised};
    let checkout = explore_checkout().await;
    let mut classic = checkout.session(ToolSet::Classic);
    let mut explore = checkout.session(ToolSet::Default);
    let mut rankings = std::collections::BTreeMap::new();
    for metric in ["cognitive", "cyclomatic", "loc", "parameters"] {
        let answer = classic.ask(
            "trellis_metrics",
            json!({"schemaVersion":1,"metric":metric,"limit":50}),
        );
        rankings.insert(metric, answer);
    }
    let basis = rankings["cognitive"]["evidenceBasis"].clone();
    assert!(
        rankings["cognitive"]["data"]["declarations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["kind"] == "anonymousFunction" && row["name"].is_null())
    );
    let partial = &rankings["cognitive"]["data"]["partialFiles"];
    assert_eq!(partial.as_array().unwrap().len(), 2, "{partial}");
    let full_schema = &advertised(OutputSchemas::Full, ToolSet::Default)[0]["outputSchema"];
    let advertised_schema =
        &advertised(OutputSchemas::Envelope, ToolSet::Default)[0]["outputSchema"];
    let mut envelopes = Vec::new();
    for metric in ["cognitive", "cyclomatic", "loc", "parameters"] {
        let args = json!({"schemaVersion":1,"target":".","kind":"workspace","aspects":["metrics"],
            "metric":metric,"expectedBasis":basis,"limit":50});
        let compact = explore.explore(args.clone());
        let mut args = args;
        args["detail"] = json!("full");
        let full = explore.explore(args);
        let full_section = crate::explore_catalog::section(&full, "metrics");
        let compact_section = crate::explore_catalog::section(&compact, "metrics");
        let full_rows = crate::explore_catalog::rows(full_section, "metric");
        let compact_rows: Vec<_> = crate::explore_catalog::expanded_rows(compact_section)
            .into_iter()
            .map(|mut row| {
                // An unnamed callable's row leaves its null name out (#1852).
                let name = row["row"]["name"].take();
                row["row"]["name"] = name;
                row["row"].take()
            })
            .collect();
        assert_eq!(compact_rows.len(), full_rows.len());
        assert_eq!(full_section["meta"]["metrics"]["partialFiles"], *partial);
        assert_eq!(full_section["meta"]["metrics"]["partialFileCount"], 2);
        assert!(
            compact_section["meta"]["metrics"]
                .get("partialFiles")
                .is_none()
        );
        for (full, compact) in full_rows.iter().zip(&compact_rows) {
            assert_eq!(
                compact
                    .as_object()
                    .unwrap()
                    .keys()
                    .map(String::as_str)
                    .collect::<Vec<_>>(),
                [
                    "cognitive",
                    "cyclomatic",
                    "kind",
                    "lines",
                    "loc",
                    "lookupKey",
                    "name",
                    "parameters",
                    "path",
                    "role"
                ]
            );
            for field in ["name", "kind", "role", "path"] {
                assert_eq!(compact[field], full[field]);
            }
            for score in ["cognitive", "cyclomatic", "loc", "parameters"] {
                let expected = rankings[score]["data"]["declarations"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|row| row["sid"] == full["sid"])
                    .unwrap()["value"]
                    .clone();
                assert_eq!(compact[score], expected);
                if score == metric {
                    assert_eq!(full["value"], expected);
                    assert!(full.get(score).is_none());
                } else {
                    assert_eq!(full[score], expected);
                }
            }
            assert!(compact["lines"]["start"].as_u64().unwrap() >= 1);
            let resolved = explore.explore(json!({"schemaVersion":1,"target":compact["lookupKey"],
                "kind":"symbol","aspects":["metrics"],"expectedBasis":basis,"detail":"full"}));
            assert_eq!(
                resolved["data"]["resolved"]["identity"]["syntaxId"],
                full["sid"]
            );
        }
        for answer in [compact, full] {
            envelopes.push(json!({"name":"trellis_explore","structuredContent":answer,
                "fullSchema":full_schema,"advertisedSchema":advertised_schema}));
        }
    }
    for detail in ["compact", "full"] {
        let answer = explore.explore(json!({"schemaVersion":1,"target":".","kind":"workspace",
            "aspects":["metrics"],"paths":["two/bad-empty.js"],"detail":detail,"expectedBasis":basis}));
        crate::explore_catalog::success(&answer);
        let section = crate::explore_catalog::section(&answer, "metrics");
        assert_eq!(section["rows"], json!([]));
        assert_eq!(section["meta"]["metrics"]["eligibleCount"], 0);
        assert_eq!(section["meta"]["metrics"]["partialFileCount"], 1);
        assert_eq!(answer["partial"], true);
        if detail == "full" {
            assert_eq!(
                section["meta"]["metrics"]["partialFiles"][0]["path"],
                "two/bad-empty.js"
            );
        }
    }
    validate_structured_content(&envelopes);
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
