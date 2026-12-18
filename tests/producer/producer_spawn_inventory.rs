//! Static dependency-direction checks over production source (#21, AC1 and AC2).
//!
//! "Production code" is every `src/**/*.rs` file except `tests.rs`,
//! `*_tests.rs`, `src/testing.rs` and the stub binary, with `#[cfg(test)]` and
//! `#[test]` items removed and comments stripped. Checks key on file and
//! program or on path tokens, never on line numbers.
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

fn src() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

fn is_test_file(path: &Path) -> bool {
    let name = path.file_name().unwrap().to_str().unwrap();
    let relative = path
        .strip_prefix(src())
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    name == "tests.rs"
        || name.ends_with("_tests.rs")
        || relative == "testing.rs"
        || relative == "bin/trellis-producer-stub.rs"
        || relative.starts_with("bin/stub/")
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Braces and semicolons inside a kept string literal are swapped for private
/// characters so item matching cannot mistake them for code.
fn shield(c: char) -> char {
    match c {
        '{' => '\u{E000}',
        '}' => '\u{E001}',
        ';' => '\u{E002}',
        other => other,
    }
}

fn unshield(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\u{E000}' => '{',
            '\u{E001}' => '}',
            '\u{E002}' => ';',
            other => other,
        })
        .collect()
}

/// Drop comments. String literals are kept as written, or blanked to `""`.
fn lex(source: &str, keep_strings: bool) -> String {
    let chars: Vec<char> = source.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    let starts = |i: usize, text: &str| {
        text.chars()
            .enumerate()
            .all(|(k, c)| chars.get(i + k) == Some(&c))
    };
    while i < chars.len() {
        let after_word = i > 0 && is_word_char(chars[i - 1]);
        if starts(i, "//") {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
        } else if starts(i, "/*") {
            let mut depth = 0;
            while i < chars.len() {
                if starts(i, "/*") {
                    depth += 1;
                    i += 2;
                } else if starts(i, "*/") {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    if chars[i] == '\n' {
                        out.push('\n');
                    }
                    i += 1;
                }
            }
        } else if !after_word && (chars[i] == 'r' || starts(i, "br")) && {
            let mut at = i + if chars[i] == 'b' { 2 } else { 1 };
            while chars.get(at) == Some(&'#') {
                at += 1;
            }
            chars.get(at) == Some(&'"')
        } {
            let mut at = i + if chars[i] == 'b' { 2 } else { 1 };
            let mut hashes = 0;
            while chars[at] == '#' {
                hashes += 1;
                at += 1;
            }
            let close: String = std::iter::once('"')
                .chain(std::iter::repeat_n('#', hashes))
                .collect();
            let body = at + 1;
            let mut end = body;
            while !starts(end, &close) {
                end += 1;
            }
            if keep_strings {
                out.extend(chars[i..end + close.len()].iter().map(|c| shield(*c)));
            } else {
                out.push_str("\"\"");
            }
            i = end + close.len();
        } else if chars[i] == '"' {
            let mut end = i + 1;
            while chars[end] != '"' {
                end += if chars[end] == '\\' { 2 } else { 1 };
            }
            if keep_strings {
                out.extend(chars[i..=end].iter().map(|c| shield(*c)));
            } else {
                out.push_str("\"\"");
            }
            i = end + 1;
        } else if chars[i] == '\'' {
            // A char literal closes within a few characters; a lifetime does not.
            let literal = if chars.get(i + 1) == Some(&'\\') {
                (i + 2..(i + 12).min(chars.len())).find(|&k| chars[k] == '\'')
            } else {
                (chars.get(i + 2) == Some(&'\'')).then_some(i + 2)
            };
            match literal {
                Some(end) => {
                    out.push_str("' '");
                    i = end + 1;
                }
                None => {
                    out.push('\'');
                    i += 1;
                }
            }
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

/// Remove items annotated `#[cfg(test)]` or `#[test]`. Strings must already be
/// blanked so a brace inside one cannot unbalance the match.
fn without_test_items(code: &str) -> String {
    let mut out = String::new();
    let mut rest = code;
    loop {
        let found = ["#[cfg(test)]", "#[test]"]
            .iter()
            .filter_map(|attribute| rest.find(attribute).map(|at| (at, attribute.len())))
            .min();
        let Some((at, length)) = found else { break };
        out.push_str(&rest[..at]);
        let mut after = &rest[at + length..];
        // The item ends at its matching brace, or at a `;` before any brace.
        let mut depth = 0_usize;
        let mut end = after.len();
        for (offset, c) in after.char_indices() {
            match c {
                '{' => depth += 1,
                '}' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        end = offset + 1;
                        break;
                    }
                }
                ';' if depth == 0 => {
                    end = offset + 1;
                    break;
                }
                _ => {}
            }
        }
        after = &after[end..];
        rest = after;
    }
    out.push_str(rest);
    out
}

/// Production code of the files `select` accepts, as `(relative path, text)`.
/// `keep_strings` keeps string literal contents; otherwise they are blanked.
fn production(select: impl Fn(&str) -> bool, keep_strings: bool) -> Vec<(String, String)> {
    let mut files = Vec::new();
    rust_files(&src(), &mut files);
    let root = src().parent().unwrap().to_owned();
    files
        .into_iter()
        .filter(|path| !is_test_file(path))
        .filter_map(|path| {
            let relative = path
                .strip_prefix(&root)
                .unwrap()
                .to_str()
                .unwrap()
                .to_owned();
            select(&relative).then(|| {
                let source = fs::read_to_string(&path).unwrap();
                let text = unshield(&without_test_items(&lex(&source, keep_strings)));
                (relative, text)
            })
        })
        .collect()
}

/// Positions of `word` as a whole identifier.
fn whole_words(text: &str, word: &str) -> usize {
    text.match_indices(word)
        .filter(|(at, _)| {
            let before = text[..*at].chars().next_back();
            let after = text[at + word.len()..].chars().next();
            !before.is_some_and(is_word_char) && !after.is_some_and(is_word_char)
        })
        .count()
}

/// Whether `prefix` ends in a path into this crate (`crate::` or `trellis::`).
fn ends_in_crate_path(prefix: &str) -> bool {
    let prefix = prefix.trim_end();
    ["crate::", "trellis::"].iter().any(|root| {
        prefix.strip_suffix(root).is_some_and(|head| {
            !head
                .chars()
                .next_back()
                .is_some_and(|c| is_word_char(c) || c == ':')
        })
    })
}

/// Whether `at` sits inside a `{ ... }` tree opened right after a crate path.
fn in_crate_use_tree(text: &str, at: usize) -> bool {
    let mut depth = 0_usize;
    for (open, c) in text[..at].char_indices().rev() {
        match c {
            '}' => depth += 1,
            '{' if depth > 0 => depth -= 1,
            '{' if ends_in_crate_path(&text[..open]) => return true,
            _ => {}
        }
    }
    false
}

/// References to the producer module: any whole-word `producer` followed by
/// `::`, preceded by `crate::` or `trellis::` whatever follows (`use
/// crate::producer as p;`), or a member of a `use crate::{...}` tree. Not
/// `semantic_producer`, `producer_id` or a bare local named `producer`.
fn producer_paths(text: &str) -> usize {
    text.match_indices("producer")
        .filter(|(at, _)| {
            let before = text[..*at].chars().next_back();
            let after = &text[at + "producer".len()..];
            !before.is_some_and(is_word_char)
                && !after.chars().next().is_some_and(is_word_char)
                && (after.trim_start().starts_with("::")
                    || ends_in_crate_path(&text[..*at])
                    || in_crate_use_tree(text, *at))
        })
        .count()
}

fn string_literals(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find('"') {
        let body = &rest[start + 1..];
        let mut end = 0;
        let bytes = body.as_bytes();
        while end < bytes.len() && bytes[end] != b'"' {
            end += if bytes[end] == b'\\' { 2 } else { 1 };
        }
        out.push(body[..end.min(body.len())].to_owned());
        rest = &body[(end + 1).min(body.len())..];
    }
    out
}

const OPERATIONS: [&str; 5] = [
    "producer_plan",
    "producer_run",
    "producer_cancel",
    "producer_status",
    "producer_pickup",
];

fn execution_references(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    if producer_paths(text) > 0 {
        found.push("a producer:: path".to_owned());
    }
    for word in [
        "spawn_producer",
        "start_run",
        "ProducerOwner",
        "PickupOwner",
    ] {
        if whole_words(text, word) > 0 {
            found.push(word.to_owned());
        }
    }
    for literal in string_literals(text) {
        if OPERATIONS.contains(&literal.as_str()) {
            found.push(format!("\"{literal}\""));
        }
    }
    found
}

#[test]
fn scanner_sees_what_it_must_and_ignores_what_it_must() {
    let source = r#"
        // crate::producer::exec in a comment
        use crate::producer::exec;
        fn run() { spawn_producer(); let op = "producer_run"; let brace = "}{;"; }
        /* start_run */
        fn semantic_producer_id() {}
        #[cfg(test)]
        mod tests { fn t() { let c = '{'; start_run(); } }
        #[test]
        fn single() { spawn_producer(); }
        fn tail() {}
    "#;
    let text = unshield(&without_test_items(&lex(source, true)));
    assert_eq!(
        whole_words(&text, "start_run"),
        0,
        "comments and test items drop"
    );
    assert_eq!(whole_words(&text, "spawn_producer"), 1);
    assert_eq!(producer_paths(&text), 1);
    assert!(text.contains("fn tail"));
    assert!(text.contains(r#""}{;""#), "string contents survive");
    assert_eq!(
        execution_references(&text),
        ["a producer:: path", "spawn_producer", "\"producer_run\""]
    );
    assert!(lex(source, false).contains("\"\""));
    assert_eq!(producer_paths("let semantic_producer::x; producer_id"), 0);
    assert_eq!(
        producer_paths("let producer = 1; fn f(producerId: u8) { producer }"),
        0
    );
    for aliased in [
        "use crate::producer as p;",
        "use crate::{producer as p};",
        "use crate::{store, producer};",
        "use trellis::producer;",
        "use trellis::{producer as p};",
    ] {
        assert_eq!(producer_paths(aliased), 1, "{aliased}");
    }
}

#[test]
fn production_scope_excludes_test_code() {
    let all = production(|_| true, false);
    let names: Vec<&str> = all.iter().map(|(name, _)| name.as_str()).collect();
    assert!(names.contains(&"src/main.rs"));
    assert!(names.contains(&"src/producer/exec.rs"));
    assert!(
        !names
            .iter()
            .any(|n| n.ends_with("_tests.rs") || n.ends_with("/tests.rs"))
    );
    assert!(!names.contains(&"src/testing.rs"));
    assert!(!names.contains(&"src/bin/trellis-producer-stub.rs"));
}

#[test]
fn spawn_sites_are_closed_inventory() {
    // (file, program expression) -> number of `Command::new(` sites.
    let expected: BTreeMap<(&str, &str), usize> = BTreeMap::from([
        // The installed `claude` CLI found on PATH, run only by an explicit, confirmed
        // `trellis install --global` or `uninstall --global` for Claude Code (#1378, owner
        // ruling 2026-12-03, recommendations 5 and 9).
        (("src/agent_install/mod.rs", "program"), 1),
        (("src/daemon/registry.rs", "executable"), 1),
        (("src/git_status.rs", "&self.executable"), 1),
        (("src/main.rs", "&compiler"), 1),
        // `bash --version` of the bash a trusted scip-java Maven build would run, for
        // `producer doctor`'s warning (#1755, owner ruling 2026-12-18).
        (("src/main.rs", "bash"), 1),
        // `start_daemon`, and the daemon's one re-exec into the opted-in allocator mode
        // (owner ruling on #1397, 2026-11-29).
        (("src/main.rs", "std::env::current_exe()?"), 2),
        (("src/producer/exec.rs", "&spec.argv[0]"), 1),
        // The pinned install command, run only by the explicit `producer install` (#880).
        (("src/producer/install.rs", "program"), 1),
        // The resident scip-java driver process (#1547, owner ruling: build the resident Java
        // producer in 0.3): the build launcher and the verified scip-java launcher, run only
        // inside a resident server, never by the daemon.
        (("src/producer/java_driver.rs", "path"), 1),
        (("src/store/topology.rs", "executable"), 1),
    ]);
    let mut actual: BTreeMap<(String, String), usize> = BTreeMap::new();
    for (file, text) in production(|_| true, false) {
        for (at, _) in text.match_indices("Command::new(") {
            let rest = &text[at + "Command::new(".len()..];
            let mut depth = 1;
            let end = rest
                .char_indices()
                .find(|(_, c)| {
                    match c {
                        '(' => depth += 1,
                        ')' => depth -= 1,
                        _ => {}
                    }
                    depth == 0
                })
                .map(|(end, _)| end)
                .unwrap();
            let program: String = rest[..end].split_whitespace().collect();
            *actual.entry((file.clone(), program)).or_default() += 1;
        }
    }
    let expected: BTreeMap<(String, String), usize> = expected
        .into_iter()
        .map(|((file, program), n)| ((file.to_owned(), program.to_owned()), n))
        .collect();
    assert_eq!(
        actual, expected,
        "production spawn sites are a closed list; a new site needs an owner decision"
    );
}

/// The reqwest sites of the opt-in OTLP exporter's client adapter (#1442): its client type,
/// the builder with its no-redirect policy, and the request conversion. Telemetry is off
/// unless the user names a collector endpoint.
const OTLP_EXPORTER_REQWEST_SITES: [&str; 4] = [
    "reqwest::blocking::Client)",
    "reqwest::blocking::Client::builder()",
    "reqwest::redirect::Policy::none()",
    "reqwest::blocking::Request::try_from(",
];

#[test]
fn download_clients_are_confined_to_explicit_model_management() {
    for (file, text) in production(|_| true, false) {
        for client in [
            "ureq",
            "isahc",
            "surf::",
            "curl::",
            "hyper_util::client",
            "hyper::client",
            "TcpStream::connect",
        ] {
            assert!(
                !text.contains(client),
                "{file} uses the HTTP/TCP client {client}"
            );
        }
        // Only the explicit model installer may download (#594). All other
        // source keeps the existing URL-parser-only exception, and the opt-in
        // OTLP span exporter (#1442, the owner's opt-in telemetry request of
        // 2026-11-30) may post spans to the collector its user configured,
        // through exactly these reqwest sites of its client adapter.
        for (at, _) in text.match_indices("reqwest") {
            let rest = &text[at..];
            assert!(
                file == "src/model_management.rs"
                    || (file == "src/mcp/session.rs" && rest.starts_with("reqwest::Url::parse("))
                    || (file == "src/telemetry.rs"
                        && OTLP_EXPORTER_REQWEST_SITES
                            .iter()
                            .any(|site| rest.starts_with(site))),
                "{file} uses reqwest outside explicit model management, URL parsing or the \
                 opt-in OTLP exporter"
            );
        }
        if file == "src/telemetry.rs" {
            assert_eq!(
                text.matches("reqwest").count(),
                OTLP_EXPORTER_REQWEST_SITES.len(),
                "the OTLP exporter's reqwest sites are a closed list (#1442)"
            );
        }
    }
    let management_references: Vec<_> = production(|_| true, false)
        .into_iter()
        .filter(|(_, text)| whole_words(text, "model_management") > 0)
        .map(|(file, _)| file)
        .collect();
    assert_eq!(
        management_references,
        ["src/lib.rs", "src/main.rs"],
        "model management is exposed by the library and called only by the explicit CLI"
    );
    // Install commands are spelled in string literals, so scan those.
    for (file, text) in production(|_| true, true) {
        for literal in string_literals(&text) {
            for forbidden in [
                "npm install",
                "pip install",
                "cargo install",
                "rustup component",
            ] {
                assert!(
                    !literal.contains(forbidden),
                    "{file} installs software: {forbidden}"
                );
            }
        }
    }
}

#[test]
fn store_and_import_reach_only_nonexecuting_producer_retention() {
    let files = production(
        |f| {
            f == "src/store.rs"
                || f.starts_with("src/store/")
                || f == "src/semantic_batch.rs"
                || f.starts_with("src/semantic_batch/")
        },
        false,
    );
    assert!(files.len() > 5);
    let module_list = production(|f| f == "src/producer/mod.rs", false);
    let siblings: Vec<String> = module_list[0]
        .1
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            let rest = line
                .strip_prefix("pub mod ")
                .or_else(|| line.strip_prefix("mod "))?;
            Some(rest.trim_end_matches(';').trim().to_owned())
        })
        .collect();
    for (file, text) in files {
        // #632 publication owns retention metadata, never producer execution.
        // #620 B3: controlled-profile context eligibility reads the static profile table and
        // the pure layout hash a controlled worktree would use; neither executes a producer.
        // The executing entry points stay banned by the word checks below.
        let allowed = if file == "src/store.rs" {
            &["retention"][..]
        } else if file == "src/store/semantic_retention.rs" {
            &["retention", "state"][..]
        } else if file == "src/semantic_batch/descriptor.rs" {
            &["profiles"][..]
        } else if file == "src/store/native_first/context.rs" {
            &["profiles", "worktree"][..]
        } else {
            &[][..]
        };
        // Here super:: names store or semantic_batch, not producer siblings.
        let reached = sibling_references(&text.replace("super::", ""), &siblings);
        assert!(
            reached.iter().all(|name| allowed.contains(&name.as_str())),
            "{file} reaches non-retention producer modules: {reached:?}"
        );
        if allowed.is_empty() {
            assert_eq!(producer_paths(&text), 0, "{file} reaches producer state");
        }
        for word in [
            "spawn_producer",
            "start_run",
            "ProducerOwner",
            "PickupOwner",
        ] {
            assert_eq!(whole_words(&text, word), 0, "{file} names {word}");
        }
    }
    for (file, text) in production(
        |f| {
            matches!(
                f,
                "src/producer/retention.rs" | "src/producer/state.rs" | "src/producer/failure.rs"
            )
        },
        false,
    ) {
        let reached = sibling_references(&text, &siblings);
        assert!(
            reached
                .iter()
                // `failure` is the record's pure failure summary (#967).
                .all(|name| matches!(
                    name.as_str(),
                    "retention" | "state" | "process_info" | "failure"
                )),
            "{file} reaches execution: {reached:?}"
        );
        for word in [
            "spawn_producer",
            "start_run",
            "ProducerOwner",
            "PickupOwner",
        ] {
            assert_eq!(whole_words(&text, word), 0, "{file} names {word}");
        }
    }
}

#[test]
fn mcp_http_watch_never_reference_producer() {
    let files = production(
        |f| {
            f.starts_with("src/mcp/")
                || f == "src/http.rs"
                || f.starts_with("src/http/")
                || f == "src/watch.rs"
        },
        true,
    );
    assert!(files.len() > 5);
    for (file, text) in files {
        assert_eq!(
            execution_references(&text),
            Vec::<String>::new(),
            "{file} references producer execution"
        );
    }
}

#[test]
fn producer_spawn_reachable_only_from_run() {
    let files = production(|_| true, false);
    assert!(files.len() > 50);
    let mut spawn = Vec::new();
    let mut start = Vec::new();
    for (file, text) in &files {
        if whole_words(text, "spawn_producer") > 0 {
            spawn.push(file.clone());
        }
        if whole_words(text, "start_run") > 0 {
            start.push(file.clone());
        }
    }
    spawn.sort();
    start.sort();
    assert_eq!(
        spawn,
        [
            "src/producer/exec.rs",
            "src/producer/run.rs",
            "src/producer/run_nested.rs"
        ],
        "spawn_producer is reachable from exec.rs (definition) and the run owner (run.rs and \
         its nested-root phase, run_nested.rs, #1636) only"
    );
    assert_eq!(
        start,
        ["src/daemon/registry.rs", "src/producer/run.rs"],
        "start_run is called from the run owner and the registry's run handler only"
    );
    let (_, registry) = files
        .iter()
        .find(|(file, _)| file == "src/daemon/registry.rs")
        .unwrap();
    assert_eq!(
        whole_words(registry, "start_run"),
        2,
        "the registry calls start_run twice: cli_producer_run and the automatic launch"
    );
}

/// The automatic re-run owner decides; it never starts a process, and it learns of edits from the
/// published head, not from raw watcher events (#660).
#[test]
fn auto_owner_names_neither_start_run_nor_watch() {
    let files = production(|_| true, false);
    let (_, auto) = files
        .iter()
        .find(|(file, _)| file == "src/producer/auto.rs")
        .unwrap();
    assert_eq!(whole_words(auto, "start_run"), 0);
    assert!(!auto.contains("watch"), "auto.rs consults a watcher");
}

/// Resident servers (#1420): a server process is created only through `spawn_resident`, which
/// only the resident owner calls; a server is lent only to the run path; the policy that keeps
/// servers comes only from the automatic owner, through the registry; and the owner learns
/// nothing from a watcher.
#[test]
fn resident_servers_start_only_through_their_owner() {
    let files = production(|_| true, false);
    let naming = |word: &str| -> Vec<String> {
        files
            .iter()
            .filter(|(_, text)| whole_words(text, word) > 0)
            .map(|(file, _)| file.clone())
            .collect()
    };
    assert_eq!(
        naming("spawn_resident"),
        ["src/producer/exec.rs", "src/producer/resident.rs"],
        "spawn_resident is reachable from exec.rs (definition) and resident.rs only"
    );
    for file in naming("acquire_server") {
        assert!(
            file == "src/producer/resident.rs"
                || file == "src/producer/run.rs"
                || file == "src/producer/run_nested.rs",
            "{file} acquires a resident server outside the run path"
        );
    }
    assert_eq!(
        naming("retain_resident"),
        ["src/daemon/registry.rs", "src/producer/auto.rs"],
        "only the automatic owner's runtime seam sets the resident policy"
    );
    let (_, resident) = files
        .iter()
        .find(|(file, _)| file == "src/producer/resident.rs")
        .unwrap();
    assert!(
        !resident.contains("watch"),
        "resident.rs consults a watcher"
    );
    assert_eq!(whole_words(resident, "start_run"), 0);
}

/// The resident scip-java driver (#1547) runs only as the hidden `resident-java-driver`
/// subcommand, which only a resident server's command names: nothing else in the daemon reaches
/// its entry point.
#[test]
fn the_java_driver_runs_only_as_its_subcommand() {
    let files = production(|_| true, false);
    let reaching: Vec<String> = files
        .iter()
        .filter(|(file, text)| {
            file != "src/producer/java_driver.rs" && text.contains("java_driver::main")
        })
        .map(|(file, _)| file.clone())
        .collect();
    assert_eq!(reaching, ["src/main.rs"]);
}

/// The body of the first `fn name(` item in `text`, braces included.
fn fn_body<'a>(text: &'a str, name: &str) -> &'a str {
    let start = text
        .find(&format!("fn {name}("))
        .unwrap_or_else(|| panic!("fn {name}"));
    let open = start + text[start..].find('{').unwrap();
    let mut depth = 0_usize;
    for (offset, c) in text[open..].char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return &text[start..=open + offset];
                }
            }
            _ => {}
        }
    }
    panic!("unbalanced fn {name}")
}

#[test]
fn pinned_install_is_reachable_only_from_the_explicit_cli_command() {
    let module_list = production(|f| f == "src/producer/mod.rs", false);
    let siblings: Vec<String> = module_list[0]
        .1
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            let rest = line
                .strip_prefix("pub mod ")
                .or_else(|| line.strip_prefix("mod "))?;
            Some(rest.trim_end_matches(';').trim().to_owned())
        })
        .collect();
    assert!(siblings.iter().any(|s| s == "install") && siblings.iter().any(|s| s == "doctor"));
    let reaches_install = |text: &str| {
        sibling_references(text, &siblings).contains(&"install".to_owned())
            || whole_words(text, "run_pinned_install") > 0
    };
    // No daemon, read, plan, run, pickup, auto-run, MCP or browser path names the installer:
    // only the CLI binary and the module itself.
    let mut reached: Vec<String> = production(|_| true, false)
        .into_iter()
        .filter(|(_, text)| reaches_install(text))
        .map(|(file, _)| file)
        .collect();
    reached.sort();
    assert_eq!(
        reached,
        ["src/main.rs", "src/producer/install.rs"],
        "the pinned install is reached only from the CLI"
    );
    // Inside the CLI, only `producer_install` names it, and only `main`'s own
    // `producer install` arm calls that, outside the daemon dispatch.
    let main = &production(|f| f == "src/main.rs", false)[0].1;
    let handler = fn_body(main, "producer_install");
    assert!(reaches_install(handler));
    let rest = main.replace(handler, "");
    assert!(
        !reaches_install(&rest),
        "main.rs names the installer elsewhere"
    );
    assert_eq!(whole_words(&rest, "producer_install"), 1, "one call site");
    let entry = fn_body(main, "main");
    assert!(entry.contains("ProducerAction::Install(args),"));
    assert!(entry.contains("=> producer_install(&args)?"));
    for function in ["dispatch_cli", "run_daemon"] {
        assert_eq!(
            whole_words(fn_body(main, function), "producer_install"),
            0,
            "{function} reaches the installer"
        );
    }
    // The installer reaches only doctor and detection; doctor itself executes nothing.
    let producer_files = production(|f| f.starts_with("src/producer/"), false);
    let text_of = |name: &str| {
        &producer_files
            .iter()
            .find(|(file, _)| file == &format!("src/producer/{name}.rs"))
            .unwrap()
            .1
    };
    let install = sibling_references(text_of("install"), &siblings);
    assert!(
        install
            .iter()
            .all(|m| matches!(m.as_str(), "detect" | "doctor")),
        "install.rs reaches {install:?}"
    );
    let doctor = sibling_references(text_of("doctor"), &siblings);
    assert!(
        doctor
            .iter()
            .all(|m| matches!(m.as_str(), "detect" | "profiles")),
        "doctor.rs reaches {doctor:?}"
    );
    for word in [
        "spawn_producer",
        "start_run",
        "Command::new",
        "ProducerOwner",
        "PickupOwner",
    ] {
        assert_eq!(
            whole_words(text_of("doctor"), word),
            0,
            "doctor names {word}"
        );
    }
}

/// The leading identifier of `text`.
fn leading_ident(text: &str) -> &str {
    let text = text.trim_start();
    let end = text
        .char_indices()
        .find(|(_, c)| !is_word_char(*c))
        .map_or(text.len(), |(end, _)| end);
    &text[..end]
}

/// The sibling modules of `src/producer/` that `text` names through `super::`,
/// `self::super::` or `crate::producer::`, including the members of a `use` tree.
fn sibling_references(text: &str, siblings: &[String]) -> Vec<String> {
    let mut found = Vec::new();
    for prefix in [
        "super::",
        "producer::",
        "crate::producer::",
        "trellis::producer::",
    ] {
        for (at, _) in text.match_indices(prefix) {
            let before = text[..at].chars().next_back();
            // `super::super::` and `self::super::` still end in one of the prefixes.
            if before.is_some_and(|c| is_word_char(c) && !text[..at].ends_with("self::")) {
                continue;
            }
            let rest = &text[at + prefix.len()..];
            let members: Vec<&str> = match rest.trim_start().strip_prefix('{') {
                Some(tree) => {
                    let mut depth = 0_usize;
                    let mut start = 0;
                    let mut parts = Vec::new();
                    for (i, c) in tree.char_indices() {
                        match c {
                            '{' => depth += 1,
                            '}' if depth == 0 => {
                                parts.push(&tree[start..i]);
                                break;
                            }
                            '}' => depth -= 1,
                            ',' if depth == 0 => {
                                parts.push(&tree[start..i]);
                                start = i + 1;
                            }
                            _ => {}
                        }
                    }
                    parts
                }
                None if rest.trim_start().starts_with('*') => vec!["*"],
                None => vec![rest],
            };
            for member in members {
                // A glob or an alias of the parent brings siblings in without naming them.
                let member = member.trim();
                if member == "*" || member.starts_with("self ") || member == "self" {
                    found.push(member.to_owned());
                    continue;
                }
                let ident = leading_ident(member);
                if siblings.iter().any(|s| s == ident) {
                    found.push(ident.to_owned());
                }
            }
        }
    }
    found.sort();
    found.dedup();
    found
}

#[test]
fn sibling_scanner_reads_paths_and_use_trees() {
    let siblings: Vec<String> = ["state", "exec", "run", "batch"].map(String::from).into();
    let seen = |text| sibling_references(text, &siblings);
    assert_eq!(
        seen("use super::state::X; super::exec::f()"),
        ["exec", "state"]
    );
    assert_eq!(
        seen("use super::{INVALID_REQUEST, batch::{self, A}, run};"),
        ["batch", "run"]
    );
    assert_eq!(seen("use crate::producer::run::Run;"), ["run"]);
    assert_eq!(seen("use self::super::exec;"), ["exec"]);
    assert!(seen("use super::{NOT_FOUND, ProducerName}; super::TrustProfile").is_empty());
    assert_eq!(seen("use super::*;"), ["*"]);
    assert_eq!(seen("use crate::{producer::run};"), ["run"]);
    assert_eq!(seen("use super::{self as p, NOT_FOUND};"), ["self as p"]);
    assert_eq!(seen("use crate::producer::*;"), ["*"]);
}

#[test]
fn pickup_reaches_only_allowed_producer_modules() {
    const ALLOWED: [&str; 5] = ["state", "batch", "import", "pickup", "pickup_watch"];
    let module_list = production(|f| f == "src/producer/mod.rs", false);
    let siblings: Vec<String> = module_list[0]
        .1
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            let rest = line
                .strip_prefix("pub mod ")
                .or_else(|| line.strip_prefix("mod "))?;
            Some(rest.trim_end_matches(';').trim().to_owned())
        })
        .collect();
    for name in ALLOWED {
        assert!(siblings.iter().any(|s| s == name), "{name} is declared");
    }
    assert!(siblings.iter().any(|s| s == "exec") && siblings.iter().any(|s| s == "run"));

    let files = production(
        |f| f.starts_with("src/producer/") && !f.ends_with("/mod.rs"),
        false,
    );
    let text_of = |name: &str| {
        files
            .iter()
            .find(|(file, _)| file == &format!("src/producer/{name}.rs"))
            .unwrap_or_else(|| panic!("src/producer/{name}.rs"))
            .1
            .clone()
    };
    for name in ["pickup", "pickup_watch"] {
        let text = text_of(name);
        let reached = sibling_references(&text, &siblings);
        let extra: Vec<_> = reached
            .iter()
            .filter(|m| !ALLOWED.contains(&m.as_str()))
            .collect();
        assert!(extra.is_empty(), "{name}.rs reaches {extra:?}");
        for word in ["spawn_producer", "start_run", "ProducerOwner"] {
            assert_eq!(whole_words(&text, word), 0, "{name}.rs names {word}");
        }
    }
    // What pickup may reach must itself never reach execution.
    for name in ["state", "batch", "import", "pickup", "pickup_watch"] {
        let text = text_of(name);
        let reached = sibling_references(&text, &siblings);
        assert!(
            !reached.iter().any(|m| m == "exec" || m == "run"),
            "{name}.rs reaches execution: {reached:?}"
        );
        for word in ["spawn_producer", "start_run"] {
            assert_eq!(whole_words(&text, word), 0, "{name}.rs names {word}");
        }
    }
}

/// The leader's owner in `src/producer/exec.rs`, the only file that may name these.
const LEADER_OWNER: &str = "src/producer/exec.rs";

/// What in one production file could reap a child it did not spawn or change how SIGCHLD
/// reaps (#624). The producer's leader is held unreaped, which pins its group ID, through the
/// last group signal; that holds only while nothing else in the process reaps it. Waiting for
/// one's own child by PID (`Child::wait`, `waitpid(pid, ..)`) stays allowed.
fn reaper_findings(file: &str, text: &str) -> Vec<String> {
    let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    let mut found = Vec::new();
    for pattern in [
        "waitpid(-1",
        "waitpid(0,",
        "libc::wait(",
        "wait3(",
        "wait4(",
        "P_ALL",
        "P_PGID",
        "SignalKind::child",
    ] {
        if compact.contains(pattern) {
            found.push(pattern.to_owned());
        }
    }
    for word in ["SIGCHLD", "SA_NOCLDWAIT", "waitid"] {
        if file != LEADER_OWNER && whole_words(text, word) > 0 {
            found.push(word.to_owned());
        }
    }
    // The owner only reads the SIGCHLD disposition, never sets it.
    let reads = compact
        .matches("sigaction(libc::SIGCHLD,std::ptr::null(),")
        .count();
    if compact.matches("sigaction(").count() != reads || compact.contains("signal(libc::SIGCHLD") {
        found.push("SIGCHLD disposition change".to_owned());
    }
    found
}

#[test]
fn reaper_scan_sees_what_it_must() {
    for (file, source) in [
        ("src/a.rs", "unsafe { libc::waitpid( -1, &mut s, 0) };"),
        ("src/a.rs", "unsafe { libc::waitpid(0, &mut s, 0) };"),
        ("src/a.rs", "unsafe { libc::wait(&mut s) };"),
        ("src/a.rs", "signal(SignalKind::child())"),
        ("src/a.rs", "libc::waitid(libc::P_PID, pid, &mut i, 0)"),
        ("src/a.rs", "let s = libc::SIGCHLD;"),
        (LEADER_OWNER, "libc::waitid(libc::P_ALL, 0, &mut i, 0)"),
        (LEADER_OWNER, "libc::sigaction(libc::SIGCHLD, &new, null)"),
        (LEADER_OWNER, "libc::signal(libc::SIGCHLD, libc::SIG_IGN)"),
    ] {
        let text = unshield(&without_test_items(&lex(source, false)));
        assert!(!reaper_findings(file, &text).is_empty(), "{file}: {source}");
    }
    for (file, source) in [
        (
            "src/a.rs",
            "child.wait(); unsafe { libc::waitpid(pid, &mut s, libc::WNOHANG) };",
        ),
        (
            LEADER_OWNER,
            "libc::waitid(libc::P_PID, pid, &mut i, 0); \
             libc::sigaction(libc::SIGCHLD, std::ptr::null(), &raw mut a)",
        ),
    ] {
        let text = unshield(&without_test_items(&lex(source, false)));
        assert_eq!(
            reaper_findings(file, &text),
            Vec::<String>::new(),
            "{source}"
        );
    }
}

#[test]
fn no_production_code_reaps_children_it_did_not_spawn() {
    let mut found = Vec::new();
    for (file, text) in production(|_| true, false) {
        for finding in reaper_findings(&file, &text) {
            found.push(format!("{file}: {finding}"));
        }
    }
    assert!(found.is_empty(), "{found:?}");
    let owner = production(|f| f == LEADER_OWNER, false);
    assert!(
        owner[0].1.contains("WNOWAIT"),
        "the leader's exit is observed without reaping it"
    );
}

/// `trellis install` (#1378) runs the `claude` CLI only from the explicit install, uninstall
/// and doctor commands: no other production code names the installer.
#[test]
fn agent_install_is_reached_only_from_its_cli_commands() {
    let mut referencing: Vec<String> = production(|_| true, false)
        .into_iter()
        .filter(|(file, _)| !file.starts_with("src/agent_install/"))
        .filter(|(_, text)| text.contains("agent_install"))
        .map(|(file, _)| file)
        .collect();
    referencing.sort();
    assert_eq!(
        referencing,
        ["src/cli/agents.rs", "src/lib.rs", "src/main.rs"]
    );
}
