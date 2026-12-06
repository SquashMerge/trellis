//! Test-support stand-ins for the build launcher and the scip-java launcher a resident scip-java
//! server runs (#1547), so the driver's protocol can be tested without a JDK or Gradle.
//!
//! `--fake-gradle <args…>` is a Gradle client. It reads the target root from the init script the
//! driver passes, appends `{"argv": [...]}` to `$TRELLIS_FAKE_GRADLE_LOG`, and then, by marker
//! files under the checkout's `.fake/`:
//! - `hang`: sleeps until it is interrupted (a cancel);
//! - `fail`: prints `Compilation failed` and exits 1; `busy`: prints Gradle's lock timeout and
//!   exits 1;
//! - `full-recompile`: prints Gradle's full-recompilation decision for `:compileJava`;
//! - `linger`: leaves a descendant (`--sleep-forever`, its PID in `.fake/linger.pid`) holding the
//!   client's output streams after the client exits.
//!
//! `scipPrintDependencies` writes `dependencies.txt`; `scipCompileAll` writes the shard of every
//! `*.java` file in the checkout (outside hidden directories) whose bytes differ from the
//! shard's, as javac's plugin rewrites the shards of recompiled sources. A shard holds its
//! source's bytes.
//!
//! Like Gradle, the first build starts a "daemon" in a session of its own (`--sleep-forever`,
//! its PID in `<registry base>/fake-daemon.pid`) and every build names it in Gradle's `--info`
//! line, and writes its `<base>/9.9.3/daemon-<pid>.out.log`, as Gradle's does, so the driver's
//! ownership of it can be tested.
//!
//! `--fake-scip-java --version` prints the pinned version text; `--fake-scip-java aggregate
//! --output <o> --targetroot <t>` writes a SCIP index of one document per shard, in path order,
//! whose `text` is the shard's bytes plus one `overridden-by <path>` line for every shard that
//! has an `overrides <this path>` line: the cross-document inverse relationship scip-java's
//! aggregator adds.

use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
};

pub const VERSION: &str = "0.0.0-SNAPSHOT";

pub fn gradle(args: &[String]) -> ! {
    let checkout = std::env::current_dir().expect("cwd");
    if let Some(log) = std::env::var_os("TRELLIS_FAKE_GRADLE_LOG") {
        let line = serde_json::json!({ "argv": args });
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log)
            .expect("gradle log");
        writeln!(file, "{line}").expect("write gradle log");
    }
    if args.iter().any(|arg| arg == "--stop") {
        std::process::exit(0);
    }
    if let Some(base) = args
        .iter()
        .find_map(|arg| arg.strip_prefix("-Dorg.gradle.daemon.registry.base="))
    {
        println!(
            "The client will now receive all logging from the daemon (pid: {}).",
            daemon(Path::new(base))
        );
    }
    let marker = |name: &str| checkout.join(".fake").join(name).exists();
    // A descendant that keeps the client's output streams open after the client exits.
    if marker("linger") {
        let pid = std::process::Command::new(std::env::current_exe().expect("stub"))
            .arg("--sleep-forever")
            .spawn()
            .expect("lingering descendant")
            .id();
        fs::write(checkout.join(".fake/linger.pid"), pid.to_string()).expect("pid");
    }
    if marker("hang") {
        loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    }
    if marker("busy") {
        println!(
            "Timeout waiting to lock journal cache. It is currently in use by another Gradle instance."
        );
        std::process::exit(1);
    }
    if marker("fail") {
        println!("> Task :compileJava FAILED\nCompilation failed; see the compiler error output.");
        std::process::exit(1);
    }
    let init = args
        .iter()
        .position(|arg| arg == "--init-script")
        .and_then(|at| args.get(at + 1))
        .expect("--init-script");
    let init = fs::read_to_string(init).expect("init script");
    let targetroot = init
        .lines()
        .find_map(|line| {
            line.trim()
                .strip_prefix("project.ext['scipTarget'] = '")
                .and_then(|rest| rest.strip_suffix('\''))
        })
        .map(PathBuf::from)
        .expect("target root");
    let full = marker("full-recompile");
    if args.iter().any(|arg| arg == "scipPrintDependencies") {
        fs::create_dir_all(&targetroot).expect("target root");
        fs::write(targetroot.join("dependencies.txt"), "fake\n").expect("dependencies");
    }
    if args.iter().any(|arg| arg == "scipCompileAll") {
        println!("> Task :compileJava");
        if full {
            println!("Full recompilation is required because the test asked for one.");
        }
        let shards = targetroot.join("META-INF/scip");
        for (relative, bytes) in java_files(&checkout) {
            let shard = shards.join(format!("{relative}.scip"));
            if full || fs::read(&shard).ok().as_deref() != Some(bytes.as_slice()) {
                fs::create_dir_all(shard.parent().unwrap()).expect("shard dir");
                fs::write(&shard, &bytes).expect("shard");
            }
        }
    }
    println!("BUILD SUCCESSFUL");
    std::process::exit(0)
}

/// The fake daemon of the registry `base`: started detached on first use.
fn daemon(base: &Path) -> u32 {
    use std::os::unix::process::CommandExt;
    let file = base.join("fake-daemon.pid");
    if let Some(pid) = fs::read_to_string(&file)
        .ok()
        .and_then(|t| t.trim().parse().ok())
    {
        return pid;
    }
    fs::create_dir_all(base).expect("registry");
    let mut command = std::process::Command::new(std::env::current_exe().expect("stub"));
    command
        .arg("--sleep-forever")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    // SAFETY: setsid is async-signal-safe; as Gradle's daemon, it leaves the caller's group.
    unsafe {
        command.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let pid = command.spawn().expect("fake daemon").id();
    // Gradle's daemon writes its log in the registry when it starts; the PID file, which tests
    // wait for, comes after it.
    let logs = base.join("9.9.3");
    fs::create_dir_all(&logs).expect("registry version");
    fs::write(logs.join(format!("daemon-{pid}.out.log")), b"").expect("daemon log");
    fs::write(&file, pid.to_string()).expect("pid file");
    pid
}

fn java_files(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = stack.pop() {
        for entry in fs::read_dir(&dir).expect("read dir").flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let relative = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            let kind = entry.file_type().expect("file type");
            if kind.is_dir() && !name.starts_with('.') {
                stack.push((entry.path(), relative));
            } else if kind.is_file() && name.ends_with(".java") {
                out.insert(relative, fs::read(entry.path()).expect("source"));
            }
        }
    }
    out
}

fn varint(mut value: u64, out: &mut Vec<u8>) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

fn field(number: u64, bytes: &[u8], out: &mut Vec<u8>) {
    varint(number << 3 | 2, out);
    varint(bytes.len() as u64, out);
    out.extend_from_slice(bytes);
}

pub fn scip_java(args: &[String]) -> ! {
    if args.first().map(String::as_str) == Some("--version") {
        println!("scip-java version {VERSION}");
        std::process::exit(0);
    }
    assert_eq!(args.first().map(String::as_str), Some("aggregate"));
    let value = |name: &str| {
        args.iter()
            .position(|arg| arg == name)
            .and_then(|at| args.get(at + 1))
            .map(PathBuf::from)
            .unwrap_or_else(|| panic!("{name}"))
    };
    let (output, targetroot) = (value("--output"), value("--targetroot"));
    let root = targetroot.join("META-INF/scip");
    let mut shards: BTreeMap<String, String> = BTreeMap::new();
    let mut stack = vec![(root.clone(), String::new())];
    while let Some((dir, prefix)) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let relative = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            if entry.file_type().expect("file type").is_dir() {
                stack.push((entry.path(), relative));
            } else if let Some(source) = relative.strip_suffix(".scip") {
                let text = fs::read_to_string(entry.path()).expect("shard");
                shards.insert(source.to_owned(), text);
            }
        }
    }
    let mut index = Vec::new();
    let mut metadata = Vec::new();
    field(3, b"file:///fake", &mut metadata);
    field(1, &metadata, &mut index);
    for (path, text) in &shards {
        let mut text = text.clone();
        for (other, other_text) in &shards {
            if other_text
                .lines()
                .any(|line| line.trim() == format!("overrides {path}"))
            {
                text.push_str(&format!("overridden-by {other}\n"));
            }
        }
        let mut document = Vec::new();
        field(1, path.as_bytes(), &mut document);
        field(5, text.as_bytes(), &mut document);
        field(2, &document, &mut index);
    }
    fs::write(output, index).expect("index");
    std::process::exit(0)
}
