//! Test-support stand-in for a semantic producer. Its behavior comes from a
//! JSON mode file named by `--mode-file <abs>`, or by the first argument when
//! that ends in `.json` (the stub then stands in for `node`, which consumes a leading
//! `--max-old-space-size=` V8 flag before its script, as the stub does). Keys, all
//! optional, run in this order:
//!
//! - `marker`: file that receives argv before anything else;
//! - `envdump`: file that receives `{env, argv, cwd, which}`;
//! - `which`: names searched on the stub's own `PATH`, recorded in the dump;
//! - `stderr`: number of lines to write to stderr;
//! - `stderrText`: text to write to stderr as it is;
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
//! - `hang`: file; it is created and the stub sleeps without answering;
//! - `ready`: a JSON object to send instead of the ready line, or `"skip"` to send none.
//!
//! `--sleep-forever` is the descendant mode used by `tree`.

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
    // As `node`, the first argument after a V8 heap flag is the script.
    let first = 1 + usize::from(
        args.get(1)
            .is_some_and(|arg| arg.starts_with("--max-old-space-size=")),
    );
    let mode_file = match args.get(first).map(String::as_str) {
        Some("--mode-file") => args.get(first + 1).cloned(),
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
        serve_driver(mode_file.as_deref(), &sha);
    }
    let mode: Value = mode_file
        .map(|path| serde_json::from_slice(&fs::read(path).expect("mode file")).expect("mode"))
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

/// The `driver` object of the mode file, read now.
fn driver_mode(mode_file: Option<&str>) -> Value {
    mode_file
        .and_then(|path| fs::read(path).ok())
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .map(|mode| mode["driver"].clone())
        .unwrap_or(Value::Null)
}

/// The resident driver protocol (#1417); returns only by exiting.
fn serve_driver(mode_file: Option<&str>, sha: &str) -> ! {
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
    match &mode["ready"] {
        Value::String(skip) if skip == "skip" => {}
        Value::Object(_) => send(mode["ready"].clone()),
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
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let mode = driver_mode(mode_file);
        if let Some(log) = mode["log"].as_str() {
            let mut file = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(log)
                .expect("driver log");
            writeln!(file, "{line}").expect("driver log");
        }
        let request: Value = serde_json::from_str(&line).expect("request");
        let id = request["id"].clone();
        if let Some(code) = mode["error"].as_str() {
            send(json!({"v": 1, "id": id, "type": "error", "code": code, "message": "stub"}));
            std::process::exit(2);
        }
        if let Some(marker) = mode["hang"].as_str() {
            fs::write(marker, []).expect("hang marker");
            sleep_forever();
        }
        if let Some(marker) = mode["mismatchOnce"].as_str()
            && !Path::new(marker).exists()
        {
            fs::write(marker, []).expect("mismatch marker");
            send(json!({"v": 1, "id": id, "type": "stateMismatch", "revision": null}));
            continue;
        }
        let output = server.join(request["output"].as_str().expect("output"));
        let typescript = mode["typescript"].as_str().unwrap_or("stub");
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
            send(
                json!({"v": 1, "id": id, "type": "done", "mode": "delta", "typescript": typescript, "reemitted": reemitted, "emitted": emitted}),
            );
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
            let mut reply = json!({"v": 1, "id": id, "type": "done", "mode": "full", "typescript": typescript, "emitted": []});
            if let Some(reason) = reason {
                reply["reason"] = json!(reason);
            }
            send(reply);
        }
    }
    std::process::exit(0);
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
