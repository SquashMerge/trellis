//! Test-support stand-in for a semantic producer. Its behavior comes from a
//! JSON mode file named by `--mode-file <abs>`, or by the first argument when
//! that ends in `.json` (the stub then stands in for `node`, which consumes a leading
//! `--max-old-space-size=` V8 flag before its script, as the stub does). For `--version`,
//! an adjacent `<executable>.version.json` supplies a separate mode. Keys, all optional,
//! run in this order:
//!
//! - `marker`: file that receives argv before anything else;
//! - `niceness`: file to which this run appends its nice value (#2102);
//! - `envdump`: file that receives `{env, argv, cwd, which}`;
//! - `which`: names searched on the stub's own `PATH`, recorded in the dump;
//! - `stderr`: number of lines to write to stderr;
//! - `stderrText`: text to write to stderr as it is;
//! - `stdoutText`: text to write to stdout as it is;
//! - `alloc`: MiB to allocate and touch;
//! - `grow`: bytes to write to the `--output` file;
//! - `emit`: SCIP file to copy to the `--output` file;
//! - `delta`: `{"reemitted": [paths]}`, written as `delta.json` beside the `--output` file: the
//!   documents this emission re-emitted, which makes the run submit a delta batch on the
//!   producer's selected base (#1416);
//! - `tree`: pidfile; spawn two sleeping descendants and record every pid;
//! - `buildData`: file that receives the number of runs, this one included, recorded in
//!   `$CARGO_TARGET_DIR/stub-runs`, to which this run appends a line (#1414);
//! - `resident`: serve stdin line by line as a resident server (#1420): `ping` answers
//!   `pong`, `alloc <MiB>` allocates and touches that much more and answers `ok`, `exit <code>`
//!   exits; end of input exits 0, as every resident row must;
//! - then one of `sleep` (forever), `abort`, or `exit` (code, default 0).
//!
//! `nested`, an object from a path to a mode object, stands in for a nested Cargo workspace
//! root's run (#1636): when the working directory holds that path, the object's keys replace
//! the mode's own, in batch and driver mode alike.
//!
//! With `--resident-driver <path> --driver-sha256 <hex>` the stub is a resident driver (#1417):
//! it answers the NDJSON protocol of `src/producer/resident_use.rs`, re-reading its mode file's
//! `driver` object for every request:
//! - `log`: file that receives every request line;
//! - `version` (default `1`) and `typescript` (default `stub`): the ready line's versions;
//! - `full`: `{"emit": scip}`, copied to the request's output;
//! - `delta`: `{"emit": scip, "reemitted": [paths]}`, or `{"escalate": reason, "emit": scip}`;
//!   a delta request with no `delta` entry escalates with reason `stub`;
//! - `mismatchOnce`: file; when it is absent, it is created and the request is answered
//!   `stateMismatch`;
//! - `error`: answer every request with this error code and exit 2;
//! - `alloc`: MiB to allocate and touch when a request arrives;
//! - `hang`: file; it is created and the stub sleeps without answering;
//! - `ready`: a JSON object to send instead of the ready line, or `"skip"` to send none;
//! - `buildData`: file; as in batch mode, the server appends to `$CARGO_TARGET_DIR/stub-runs`
//!   at start and writes the number of lines there into it;
//! - `buildScripts`: `{"<package>-<hash>": recorded}`; at start the server makes each build
//!   script run directory `$CARGO_TARGET_DIR/debug/build/<package>-<hash>/out`, with Cargo's
//!   `output` file when `recorded` is true (#1651).
//!
//! With `--resident-native <key>` it speaks a native driver's variant, rust-analyzer's (#1419,
//! `rustAnalyzer`) or Pyrefly's (#1508, `pyrefly`): its ready line names the engine under that
//! key (`version`, default `1`), its replies carry it and echo the SHA-256 of every `changed`
//! and `added` document it read from the worktree (`badEcho`: a wrong one), it may ask for a
//! new server (`reloadOnce`), and it answers an in-band cancel:
//! - `hangUntilCancel`: file; it is created and the request waits for its cancel, which is
//!   answered `cancelled` at the request's revision (`cancelRevision`: `null` for none).
//!
//! As rust-analyzer's (`rustAnalyzer`) it speaks protocol 2 (#1690): its ready line announces
//! sidecar format 1, and each `done` writes the request's `expansions` sidecar and echoes its
//! length and SHA-256. The sidecar has one record-free `complete` entry per document of the
//! output, with the SHA-256 of its worktree text, unless the `expansions` key names a file to
//! copy instead. `badExpansions` breaks it: `missing` writes none, `echo` echoes a wrong hash,
//! `noEcho` sends no echo, `entry` drops the last document's entry, `hash` gives the first entry
//! a wrong text hash.
//!
//! As the native drivers do, it keeps the revision of its last emission and answers a `delta`
//! from any other revision `stateMismatch`, and it asks for a new server (`reload`) when a path
//! of the request's step is one of `buildInputs`, before anything else (#1636).
//!
//! `--sleep-forever` is the descendant mode used by `tree`.
//!
//! `--fake-gradle` and `--fake-scip-java` stand in for the build launcher and the scip-java
//! launcher a resident scip-java server runs (#1547; `stub/fake_java.rs`).

#[path = "stub/fake_java.rs"]
mod fake_java;
#[path = "../process_info.rs"]
#[allow(dead_code)]
mod process_info;

use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--sleep-forever") {
        sleep_forever();
    }
    match args.get(1).map(String::as_str) {
        Some("--fake-gradle") => fake_java::gradle(&args[2..]),
        Some("--fake-scip-java") => fake_java::scip_java(&args[2..]),
        _ => {}
    }
    // As `node`, the first argument after a V8 heap flag is the script.
    let first = 1 + usize::from(
        args.get(1)
            .is_some_and(|arg| arg.starts_with("--max-old-space-size=")),
    );
    let mode_file = match args.get(first).map(String::as_str) {
        Some("--mode-file") => args.get(first + 1).cloned(),
        Some("--version") => {
            let mode = Path::new(&args[0]).with_extension("version.json");
            mode.is_file().then(|| mode.to_string_lossy().into_owned())
        }
        Some(first) if first.ends_with(".json") => Some(first.to_owned()),
        _ => None,
    };
    if let Some(at) = args.iter().position(|arg| arg == "--resident-driver") {
        let sha = args
            .iter()
            .position(|arg| arg == "--driver-sha256")
            .and_then(|at| args.get(at + 1))
            .expect("--driver-sha256")
            .clone();
        let _ = at;
        let native = args
            .iter()
            .position(|arg| arg == "--resident-native")
            .and_then(|at| args.get(at + 1))
            .cloned();
        serve_driver(mode_file.as_deref(), &sha, native.as_deref());
    }
    let mode: Value = mode_file
        .map(|path| serde_json::from_slice(&fs::read(path).expect("mode file")).expect("mode"))
        .map(scoped)
        .unwrap_or_else(|| json!({}));
    let output = args
        .iter()
        .position(|arg| arg == "--output")
        .and_then(|at| args.get(at + 1))
        .map(PathBuf::from);

    if let Some(marker) = mode["marker"].as_str() {
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(marker)
            .expect("marker");
        writeln!(file, "{}", args.join(" ")).expect("marker");
    }
    if let Some(report) = mode["niceness"].as_str() {
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(report)
            .expect("niceness");
        writeln!(file, "{}", process_info::niceness(0)).expect("niceness");
    }
    if let Some(dump) = mode["envdump"].as_str() {
        let env: serde_json::Map<String, Value> =
            std::env::vars().map(|(k, v)| (k, json!(v))).collect();
        let which: serde_json::Map<String, Value> = mode["which"]
            .as_str()
            .unwrap_or("")
            .split(',')
            .filter(|name| !name.is_empty())
            .map(|name| (name.to_owned(), json!(find_on_path(name))))
            .collect();
        let report = json!({
            "env": env,
            "argv": args,
            "cwd": std::env::current_dir().ok(),
            "which": which,
        });
        fs::write(dump, serde_json::to_vec(&report).expect("dump")).expect("envdump");
    }
    if let Some(lines) = mode["stderr"].as_u64() {
        let mut stderr = std::io::stderr();
        for line in 0..lines {
            let _ = writeln!(stderr, "stub stderr line {line}");
        }
    }
    if let Some(text) = mode["stderrText"].as_str() {
        let _ = std::io::stderr().write_all(text.as_bytes());
    }
    if let Some(text) = mode["stdoutText"].as_str() {
        let _ = std::io::stdout().write_all(text.as_bytes());
    }
    let _held = mode["alloc"].as_u64().map(|mib| {
        let block = vec![1_u8; mib as usize * 1024 * 1024];
        std::hint::black_box(block)
    });
    if let Some(bytes) = mode["grow"].as_u64() {
        let path = output.as_deref().expect("--output for grow");
        fs::write(path, vec![0_u8; bytes as usize]).expect("grow");
    }
    if let Some(source) = mode["emit"].as_str() {
        let path = output.as_deref().expect("--output for emit");
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("output directory");
        }
        fs::copy(source, path).expect("emit");
    }
    if mode["delta"].is_object() {
        let path = output.as_deref().expect("--output for delta");
        let request = path.with_file_name("delta.json");
        fs::write(request, serde_json::to_vec(&mode["delta"]).expect("delta")).expect("delta");
    }
    if let Some(pidfile) = mode["tree"].as_str() {
        let exe = std::env::current_exe().expect("current_exe");
        let mut pids = vec![std::process::id()];
        let identity = |pid: u32| json!({"pid": pid, "start_time": process_info::start_time(pid as libc::pid_t).expect("process identity")});
        let mut identities = vec![identity(std::process::id())];
        for _ in 0..2 {
            // The descendants outlive this process on purpose.
            #[allow(clippy::zombie_processes)]
            let child = Command::new(&exe)
                .arg("--sleep-forever")
                .spawn()
                .expect("descendant");
            pids.push(child.id());
            identities.push(identity(child.id()));
        }
        fs::write(
            Path::new(pidfile).with_extension("identity.json"),
            serde_json::to_vec(&identities).expect("encode process identities"),
        )
        .expect("identity file");
        let text: String = pids.iter().map(|pid| format!("{pid}\n")).collect();
        fs::write(pidfile, text).expect("pidfile");
    }
    if let Some(report) = mode["buildData"].as_str() {
        let target = PathBuf::from(std::env::var_os("CARGO_TARGET_DIR").expect("CARGO_TARGET_DIR"));
        fs::create_dir_all(&target).expect("target directory");
        let runs = target.join("stub-runs");
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&runs)
            .expect("stub-runs");
        writeln!(file, "run").expect("stub-runs");
        let count = fs::read_to_string(&runs)
            .expect("stub-runs")
            .lines()
            .count();
        fs::write(report, count.to_string()).expect("build data report");
    }
    if mode["resident"].as_bool() == Some(true) {
        serve();
    }
    if mode["sleep"].as_bool() == Some(true) {
        sleep_forever();
    }
    if mode["abort"].as_bool() == Some(true) {
        std::process::abort();
    }
    std::process::exit(mode["exit"].as_i64().unwrap_or(0) as i32);
}

/// The resident mode's line protocol; returns only by exiting.
fn serve() -> ! {
    use std::io::BufRead;
    let mut held: Vec<Vec<u8>> = Vec::new();
    let mut out = std::io::stdout();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let mut words = line.split_whitespace();
        let reply = match (words.next(), words.next()) {
            (Some("ping"), _) => "pong".to_owned(),
            (Some("alloc"), Some(mib)) => {
                let mib: usize = mib.parse().unwrap_or(0);
                held.push(std::hint::black_box(vec![1_u8; mib * 1024 * 1024]));
                "ok".to_owned()
            }
            (Some("exit"), code) => {
                std::process::exit(code.and_then(|c| c.parse().ok()).unwrap_or(0))
            }
            _ => format!("unknown {line}"),
        };
        if writeln!(out, "{reply}").and_then(|()| out.flush()).is_err() {
            break;
        }
    }
    std::process::exit(0);
}

/// `mode` with the keys of each `nested` entry whose path the working directory holds.
fn scoped(mut mode: Value) -> Value {
    let Some(nested) = mode.get("nested").and_then(Value::as_object).cloned() else {
        return mode;
    };
    let object = mode.as_object_mut().expect("mode object");
    object.remove("nested");
    for (path, entry) in nested {
        if Path::new(&path).exists()
            && let Some(entry) = entry.as_object()
        {
            for (key, value) in entry {
                object.insert(key.clone(), value.clone());
            }
        }
    }
    mode
}

/// The `driver` object of the mode file, read now.
fn driver_mode(mode_file: Option<&str>) -> Value {
    mode_file
        .and_then(|path| fs::read(path).ok())
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .map(|mode| scoped(mode)["driver"].clone())
        .unwrap_or(Value::Null)
}

/// The resident driver protocol (#1417; a native driver's variant with its engine key, #1419,
/// #1508); returns only by exiting.
fn serve_driver(mode_file: Option<&str>, sha: &str, native: Option<&str>) -> ! {
    let rust = native.is_some();
    let engine_key = native.unwrap_or("typescript");
    // rust-analyzer's protocol 2 writes an expansion sidecar (#1690).
    let expansions = native == Some("rustAnalyzer");
    let v = if expansions { 2 } else { 1 };
    use std::io::BufRead;
    let mut out = std::io::stdout();
    let mut send = |value: Value| {
        let mut line = serde_json::to_vec(&value).expect("reply");
        line.push(b'\n');
        if out.write_all(&line).and_then(|()| out.flush()).is_err() {
            std::process::exit(0);
        }
    };
    let mode = driver_mode(mode_file);
    if let Some(report) = mode["buildData"].as_str() {
        let target = PathBuf::from(std::env::var_os("CARGO_TARGET_DIR").expect("CARGO_TARGET_DIR"));
        fs::create_dir_all(&target).expect("target directory");
        let runs = target.join("stub-runs");
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&runs)
            .expect("stub-runs");
        writeln!(file, "server").expect("stub-runs");
        let count = fs::read_to_string(&runs)
            .expect("stub-runs")
            .lines()
            .count();
        fs::write(report, count.to_string()).expect("build data report");
    }
    if let Some(scripts) = mode["buildScripts"].as_object() {
        let target = PathBuf::from(std::env::var_os("CARGO_TARGET_DIR").expect("CARGO_TARGET_DIR"));
        for (name, recorded) in scripts {
            let run = target.join("debug/build").join(name);
            fs::create_dir_all(run.join("out")).expect("build script run directory");
            if recorded.as_bool() == Some(true) {
                fs::write(run.join("output"), "cargo:rerun-if-changed=build.rs\n")
                    .expect("build script output");
            }
        }
    }
    match &mode["ready"] {
        Value::String(skip) if skip == "skip" => {}
        Value::Object(_) => send(mode["ready"].clone()),
        _ if expansions => send(json!({
            "v": v,
            "type": "ready",
            "driverSha256": sha,
            engine_key: mode["version"].as_str().unwrap_or("1"),
            "expansions": 1,
        })),
        _ if rust => send(json!({
            "v": v,
            "type": "ready",
            "driverSha256": sha,
            engine_key: mode["version"].as_str().unwrap_or("1"),
        })),
        _ => send(json!({
            "v": 1,
            "type": "ready",
            "driverSha256": sha,
            "scipTypescript": mode["version"].as_str().unwrap_or("1"),
            "typescript": mode["typescript"].as_str().unwrap_or("stub"),
            "node": "stub",
        })),
    }
    let server = std::env::current_dir()
        .expect("cwd")
        .parent()
        .expect("server directory")
        .to_path_buf();
    let mut lines = std::io::stdin().lock().lines();
    // A native driver's revision: that of its last emission.
    let mut at: Option<String> = None;
    let log_line = |mode: &Value, line: &str| {
        if let Some(log) = mode["log"].as_str() {
            let mut file = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(log)
                .expect("driver log");
            writeln!(file, "{line}").expect("driver log");
        }
    };
    while let Some(Ok(line)) = lines.next() {
        let mode = driver_mode(mode_file);
        log_line(&mode, &line);
        let request: Value = serde_json::from_str(&line).expect("request");
        let id = request["id"].clone();
        // A cancel that arrives with nothing in flight is ignored, as the driver does.
        if request["op"] == "cancel" {
            continue;
        }
        if let Some(code) = mode["error"].as_str() {
            send(json!({"v": v, "id": id, "type": "error", "code": code, "message": "stub"}));
            std::process::exit(2);
        }
        let _held = mode["alloc"]
            .as_u64()
            .map(|mib| std::hint::black_box(vec![1_u8; mib as usize * 1024 * 1024]));
        if let Some(marker) = mode["hang"].as_str() {
            fs::write(marker, []).expect("hang marker");
            sleep_forever();
        }
        if rust && let Some(marker) = mode["hangUntilCancel"].as_str() {
            fs::write(marker, []).expect("hang marker");
            for line in lines.by_ref() {
                let Ok(line) = line else {
                    std::process::exit(0)
                };
                log_line(&mode, &line);
                let cancel: Value = serde_json::from_str(&line).expect("cancel");
                if cancel["op"] == "cancel" && cancel["id"] == id {
                    let revision = match &mode["cancelRevision"] {
                        Value::Null if mode.get("cancelRevision").is_some() => Value::Null,
                        _ => request["revision"].clone(),
                    };
                    at = revision.as_str().map(str::to_owned);
                    send(json!({"v": v, "id": id, "type": "cancelled", "revision": revision}));
                    break;
                }
            }
            continue;
        }
        let step_paths = || {
            ["changed", "added", "deleted", "others"]
                .into_iter()
                .flat_map(|key| request[key].as_array().cloned().unwrap_or_default())
        };
        if rust
            && let Some(inputs) = mode["buildInputs"].as_array()
            && step_paths().any(|path| inputs.contains(&path))
        {
            send(json!({"v": v, "id": id, "type": "reload", "reason": "build input"}));
            continue;
        }
        if rust && request["op"] == "delta" && request["from"].as_str() != at.as_deref() {
            send(json!({"v": v, "id": id, "type": "stateMismatch", "revision": at}));
            continue;
        }
        if let Some(marker) = mode["mismatchOnce"].as_str()
            && !Path::new(marker).exists()
        {
            fs::write(marker, []).expect("mismatch marker");
            send(json!({"v": v, "id": id, "type": "stateMismatch", "revision": null}));
            continue;
        }
        let output = server.join(request["output"].as_str().expect("output"));
        let typescript = mode["typescript"].as_str().unwrap_or("stub");
        let version = mode["version"].as_str().unwrap_or("1");
        // A native driver's variant: its engine field, and the hashes of the texts it read.
        let engine = |reply: &mut Value| {
            if !rust {
                return;
            }
            let object = reply.as_object_mut().expect("reply");
            object.remove("typescript");
            object.insert(engine_key.to_owned(), json!(version));
            if mode["noEcho"] == true {
                return;
            }
            // Every document the worktree holds: those `worktree.json` lists and those the
            // request adds, as the worktree has them now.
            let manifest: Value = fs::read(server.join("worktree.json"))
                .ok()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .unwrap_or(Value::Null);
            let mut paths: Vec<String> = manifest["documents"]
                .as_object()
                .map(|documents| documents.keys().cloned().collect())
                .unwrap_or_default();
            paths.extend(
                request["added"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_owned),
            );
            paths.sort();
            paths.dedup();
            let mut documents = Vec::new();
            for path in paths {
                if mode["missingEcho"].as_str() == Some(path.as_str()) {
                    continue;
                }
                let Ok(bytes) = fs::read(&path) else { continue };
                let mut sha = sha256_hex(&bytes);
                if mode["badEcho"] == true
                    && request["changed"]
                        .as_array()
                        .is_some_and(|changed| changed.iter().any(|item| item == &path))
                {
                    sha = "0".repeat(64);
                }
                documents.push(json!({"path": path, "sha256": sha}));
            }
            object.insert("documents".to_owned(), json!(documents));
        };
        // Protocol 2: the sidecar beside the output, and its echo.
        let sidecar = |reply: &mut Value| {
            if !expansions {
                return;
            }
            let path = server.join(request["expansions"].as_str().expect("expansions"));
            let bad = mode["badExpansions"].as_str().unwrap_or("");
            let bytes = match mode["expansions"].as_str() {
                Some(source) => fs::read(source).expect("expansions"),
                None => stub_sidecar(&output, bad),
            };
            if bad != "missing" {
                fs::write(&path, &bytes).expect("expansions");
            }
            let sha = if bad == "echo" {
                "0".repeat(64)
            } else {
                sha256_hex(&bytes)
            };
            if bad != "noEcho" {
                reply["expansions"] = json!({"bytes": bytes.len(), "sha256": sha});
            }
        };
        if let Some(marker) = mode["reloadOnce"].as_str()
            && rust
            && !Path::new(marker).exists()
        {
            fs::write(marker, []).expect("reload marker");
            send(json!({"v": v, "id": id, "type": "reload", "reason": "stub"}));
            continue;
        }
        let copy = |entry: &Value| {
            if let Some(source) = entry["emit"].as_str() {
                fs::copy(source, &output).expect("emit");
            }
        };
        if request["op"] == "delta" && mode["delta"]["reemitted"].is_array() {
            copy(&mode["delta"]);
            let reemitted = mode["delta"]["reemitted"].clone();
            let emitted = mode["delta"]["emitted"].clone();
            let emitted = if emitted.is_array() {
                emitted
            } else {
                reemitted.clone()
            };
            let mut reply = json!({"v": v, "id": id, "type": "done", "mode": "delta", "typescript": typescript, "reemitted": reemitted, "emitted": emitted});
            engine(&mut reply);
            sidecar(&mut reply);
            at = request["revision"].as_str().map(str::to_owned);
            send(reply);
        } else {
            let reason = (request["op"] == "delta").then(|| {
                mode["delta"]["escalate"]
                    .as_str()
                    .unwrap_or("stub")
                    .to_owned()
            });
            let entry = if reason.is_some() && mode["delta"]["emit"].is_string() {
                &mode["delta"]
            } else {
                &mode["full"]
            };
            copy(entry);
            let mut reply = json!({"v": v, "id": id, "type": "done", "mode": "full", "typescript": typescript, "emitted": []});
            if let Some(reason) = reason {
                reply["reason"] = json!(reason);
            }
            engine(&mut reply);
            sidecar(&mut reply);
            at = request["revision"].as_str().map(str::to_owned);
            send(reply);
        }
    }
    std::process::exit(0);
}

/// A record-free sidecar for the SCIP index at `output`: one `complete` entry per document, in
/// its order, with the SHA-256 of the document's text in the working directory (#1690).
fn stub_sidecar(output: &Path, bad: &str) -> Vec<u8> {
    use protobuf::Message;
    let index = fs::read(output)
        .ok()
        .and_then(|bytes| scip::types::Index::parse_from_bytes(&bytes).ok())
        .unwrap_or_default();
    let mut documents: Vec<Value> = index
        .documents
        .iter()
        .map(|document| {
            let text = fs::read(&document.relative_path).unwrap_or_default();
            json!({"path": document.relative_path, "sha256": sha256_hex(&text),
                   "status": "complete", "triggers": [], "uses": [], "generated": [],
                   "members": []})
        })
        .collect();
    if bad == "entry" {
        documents.pop();
    }
    if bad == "hash"
        && let Some(first) = documents.first_mut()
    {
        first["sha256"] = json!("0".repeat(64));
    }
    serde_json::to_vec(&json!({"v": 1, "documents": documents})).expect("sidecar")
}

fn sleep_forever() -> ! {
    loop {
        std::thread::sleep(std::time::Duration::from_secs(3600));
    }
}

fn find_on_path(name: &str) -> Option<String> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| is_executable(candidate))
        .map(|found| found.display().to_string())
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
