#![cfg(feature = "test-support")]
//! Opt-in #1377 response-size and post-#1639 parity replay against a fixed Trellis checkout.
use crate::{child, mcp_protocol::modern};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    env, fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
};

struct Replay<'a> {
    binary: &'a Path,
    home: &'a Path,
    root: &'a Path,
}

impl Replay<'_> {
    fn command(&self) -> Command {
        let mut command = trellis::testing::owned(Command::new(self.binary));
        command
            .current_dir(self.root)
            .env("HOME", self.home)
            .env("XDG_CACHE_HOME", self.home.join("cache"))
            .env("XDG_DATA_HOME", self.home.join("data"))
            .env("XDG_CONFIG_HOME", self.home.join("config"))
            .env("TRELLIS_SEARCH_BACKEND", "cpu")
            .env(child::DAEMON_STDERR, self.home.join("daemon-stderr.log"));
        command
    }

    fn stop(&self) {
        child::run_cli(
            self.command().args(["daemon", "stop"]),
            "replay daemon stop",
        );
    }

    fn run(&self, pin: &Value, calls: &[Value], detail: Option<&str>) -> Vec<Vec<u8>> {
        let stderr = fs::File::create(self.home.join("replay-mcp-stderr.log")).unwrap();
        let mut server = Server(
            self.command()
                .args(["mcp", "--tools", "explore", "--workspace"])
                .arg(self.root)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(stderr)
                .spawn()
                .unwrap(),
        );
        let mut out = BufReader::new(server.0.stdout.take().unwrap());
        let mut input = server.0.stdin.take().unwrap();
        let mut exchange = |request: Value| {
            writeln!(input, "{request}").unwrap();
            let mut line = Vec::new();
            out.read_until(b'\n', &mut line).unwrap();
            assert_eq!(line.last(), Some(&b'\n'), "missing reply: {request}");
            line
        };
        let discover = exchange(modern(json!(1), "server/discover", json!({})));
        assert!(
            serde_json::from_slice::<Value>(&discover)
                .unwrap()
                .get("result")
                .is_some()
        );
        let explore = |id, args| {
            modern(
                json!(id),
                "tools/call",
                json!({"name":"trellis_explore","arguments":args}),
            )
        };
        // A native-ready checkout can still be warming its published architecture. Give each
        // daemon a separate warm-up read before measuring; assert the index did not move.
        let warmup = explore(
            2,
            json!({"schemaVersion":1,"target":".","kind":"directory",
                "aspects":["declaration"],"paths":["src/main.rs"],"limit":1,"expectedBasis":pin}),
        );
        let mut warmed = false;
        for _ in 0..12 {
            let answer = serde_json::from_slice::<Value>(&exchange(warmup.clone())).unwrap();
            let content = &answer["result"]["structuredContent"];
            if content["error"]["code"] != "building" {
                assert_eq!(&content["basis"], pin, "{answer}");
                warmed = true;
                break;
            }
        }
        assert!(warmed, "Explore architecture did not finish building");

        let replies = calls
            .iter()
            .enumerate()
            .map(|(index, call)| {
                let mut args = call["args"].clone();
                if let Some(detail) = detail {
                    args["detail"] = json!(detail);
                }
                let line = exchange(explore(index + 10, args));
                assert!(line.len() <= trellis::mcp::wire::RESPONSE_BYTES);
                let answer: Value = serde_json::from_slice(&line).unwrap();
                let content = &answer["result"]["structuredContent"];
                assert!(content.is_object(), "{answer}");
                if content.get("data").is_some() {
                    assert_eq!(&content["basis"], pin, "{answer}");
                    assert_eq!(content["catchingUp"], false, "{answer}");
                }
                line
            })
            .collect();
        drop(input);
        assert!(server.0.wait().unwrap().success());
        replies
    }
}

impl Drop for Replay<'_> {
    fn drop(&mut self) {
        let _ = self.command().args(["daemon", "stop"]).output();
    }
}

struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn report(calls: &[Value], arms: [&[Vec<u8>]; 3]) {
    let mut groups = BTreeMap::<&str, [Vec<usize>; 3]>::new();
    for (index, call) in calls.iter().enumerate() {
        let kind = call["args"]["kind"].as_str().unwrap_or("(omitted)");
        for (arm, replies) in arms.iter().enumerate() {
            for key in ["overall", kind] {
                groups.entry(key).or_default()[arm].push(replies[index].len());
            }
        }
    }
    for (name, replies) in ["old default", "compact", "full"].into_iter().zip(arms) {
        let mut outcomes = BTreeMap::<String, usize>::new();
        for reply in replies {
            let answer: Value = serde_json::from_slice(reply).unwrap();
            let status = answer["result"]["structuredContent"]["error"]["code"]
                .as_str()
                .unwrap_or("success");
            *outcomes.entry(status.to_owned()).or_default() += 1;
        }
        let largest = replies.iter().map(Vec::len).max().unwrap();
        println!("{name}: largest {largest} bytes; outcomes {outcomes:?}");
    }
    println!("group | calls | old default mean/median | compact mean/median | full mean/median");
    for (kind, sizes) in &mut groups {
        let results = sizes.each_mut().map(|bytes| {
            bytes.sort_unstable();
            let count = bytes.len();
            let mean = bytes.iter().sum::<usize>() as f64 / count as f64;
            let median = (bytes[(count - 1) / 2] + bytes[count / 2]) as f64 / 2.0;
            format!("{mean:.2} / {median:.2}")
        });
        println!("{kind} | {} | {}", sizes[0].len(), results.join(" | "));
    }
}

#[test]
#[ignore = "requires the owner-published call list, baseline binary and dedicated checkout"]
fn explore_replay_1377() {
    let path = |name| fs::canonicalize(PathBuf::from(env::var_os(name).expect(name))).unwrap();
    let root = path("TRELLIS_REPLAY_ROOT");
    let baseline = path("TRELLIS_REPLAY_BASELINE");
    let current = Path::new(env!("CARGO_BIN_EXE_trellis"));
    let dataset: Value =
        serde_json::from_slice(&fs::read(path("TRELLIS_REPLAY_CALLS")).unwrap()).unwrap();
    let calls = dataset["calls"].as_array().unwrap();
    assert_eq!(calls.len(), 694, "the #1660 extracted call set");
    let home = tempfile::tempdir().unwrap();
    let before = Replay {
        binary: &baseline,
        home: home.path(),
        root: &root,
    };
    let publication = child::run_cli_json(
        before.command().arg("index").arg("--workspace").arg(&root),
        "replay checkout index",
    );
    let pin = &publication["publishedRevision"];
    assert!(pin.is_object(), "{publication}");
    assert_eq!(child::settled(before.command(), &root, Some(pin)), *pin);
    let old = before.run(pin, calls, None);
    before.stop();
    let after = Replay {
        binary: current,
        ..before
    };
    assert_eq!(child::settled(after.command(), &root, Some(pin)), *pin);
    let compact = after.run(pin, calls, None);
    let full = after.run(pin, calls, Some("full"));
    after.stop();

    report(calls, [&old, &compact, &full]);
    let differing: Vec<_> = old
        .iter()
        .zip(&full)
        .enumerate()
        .filter_map(|(i, (old, full))| (old != full).then_some(i))
        .collect();
    assert!(
        differing.is_empty(),
        "non-identical full replies at indexes {differing:?}"
    );
    assert!(compact.iter().map(Vec::len).sum::<usize>() < old.iter().map(Vec::len).sum::<usize>());
    println!(
        "Full parity: {} byte-identical JSON-RPC lines, 0 exclusions",
        old.len()
    );
}
