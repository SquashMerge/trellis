use super::*;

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

/// A `Document` with `path` and one opaque symbol field, so two documents can differ in bytes.
fn document(path: &str, symbol: &str) -> Vec<u8> {
    let mut out = Vec::new();
    field(1, path.as_bytes(), &mut out);
    let mut info = Vec::new();
    field(1, symbol.as_bytes(), &mut info);
    field(3, &info, &mut out);
    out
}

fn index(documents: &[(&str, &str)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut metadata = Vec::new();
    varint(1 << 3, &mut metadata);
    varint(0, &mut metadata);
    field(1, &metadata, &mut out);
    for (path, symbol) in documents {
        field(2, &document(path, symbol), &mut out);
    }
    // An external symbol after the documents keeps its place.
    field(3, b"external", &mut out);
    out
}

fn sha(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

#[test]
fn task_names_follow_gradle_and_never_become_options() {
    for good in [
        "bootBuildInfo",
        ":bootBuildInfo",
        ":app:lint-check",
        "a.b",
        "autoLintGradle",
    ] {
        assert!(valid_task_name(good), "{good}");
    }
    for bad in [
        "",
        ":",
        "::x",
        "a::b",
        "a:",
        "-x",
        "--offline",
        "a b",
        "a/b",
        "a\\b",
        "a*",
        "a?b",
        "a|b",
        "a<b",
        "a\"b",
        ".a",
        "a.",
        "a\tb",
        "a\u{7}",
    ] {
        assert!(!valid_task_name(bad), "{bad:?}");
    }
    assert!(valid_task_name(&"a".repeat(MAX_TASK_NAME)));
    assert!(!valid_task_name(&"a".repeat(MAX_TASK_NAME + 1)));
}

#[test]
fn requests_name_their_own_output_and_relative_paths() {
    let full = parse_request(
        r#"{"v":1,"id":"abc123","revision":"r1","projectRoot":"file:///x","output":"out/abc123.scip","op":"full","changed":[],"added":[],"deleted":[],"others":[]}"#,
    )
    .unwrap();
    assert_eq!(full.op, Op::Full);
    let delta = parse_request(
        r#"{"v":1,"id":"d1","revision":"r2","output":"out/d1.scip","op":"delta","from":"r1","base":"r0","changed":["src/A.java"],"added":["src/B.java"],"deleted":["src/C.java"]}"#,
    )
    .unwrap();
    assert_eq!(
        delta.op,
        Op::Delta {
            from: "r1".into(),
            base: "r0".into()
        }
    );
    assert_eq!(delta.changed, ["src/A.java"]);
    for bad in [
        // Another output than out/<id>.scip.
        r#"{"v":1,"id":"d1","revision":"r","output":"out/x.scip","op":"full"}"#,
        r#"{"v":1,"id":"../d1","revision":"r","output":"out/../d1.scip","op":"full"}"#,
        // A path that leaves the checkout.
        r#"{"v":1,"id":"d1","revision":"r","output":"out/d1.scip","op":"delta","from":"a","base":"b","changed":["../x.java"]}"#,
        r#"{"v":1,"id":"d1","revision":"r","output":"out/d1.scip","op":"delta","from":"a","base":"b","added":["/x.java"]}"#,
        // A delta without its base, another protocol, another op.
        r#"{"v":1,"id":"d1","revision":"r","output":"out/d1.scip","op":"delta","from":"a"}"#,
        r#"{"v":2,"id":"d1","revision":"r","output":"out/d1.scip","op":"full"}"#,
        r#"{"v":1,"id":"d1","revision":"r","output":"out/d1.scip","op":"cancel"}"#,
    ] {
        assert!(parse_request(bad).is_err(), "{bad}");
    }
}

#[test]
fn a_delta_reemits_what_differs_from_the_base_and_what_changed_since() {
    let hash = |text: &str| sha(text.as_bytes());
    let mut base = Base {
        revision: "r0".into(),
        documents: [
            ("A.java", "a"),
            ("B.java", "b"),
            ("C.java", "c"),
            ("Gone.java", "g"),
        ]
        .into_iter()
        .map(|(path, text)| (path.to_owned(), hash(text)))
        .collect(),
        touched: BTreeSet::new(),
    };
    // Step 1 edits A (output changes) and B (output identical: a comment, say); the
    // aggregate also changes C, an overridden type's document whose overriders moved.
    base.apply(&["A.java".into(), "B.java".into()], &[], &[]);
    let aggregate: BTreeMap<String, [u8; 32]> = [
        ("A.java", "a2"),
        ("B.java", "b"),
        ("C.java", "c2"),
        ("New.java", "n"),
    ]
    .into_iter()
    .map(|(path, text)| (path.to_owned(), hash(text)))
    .collect();
    // Gone.java has no output any more but still exists: it is re-emitted (and so excluded).
    let reemitted = base.reemitted(&aggregate, &|path| path == "Gone.java");
    assert_eq!(
        reemitted.into_iter().collect::<Vec<_>>(),
        ["A.java", "B.java", "C.java", "Gone.java", "New.java"]
    );
    // A revert: A's output is the base's again and A is untouched by later steps, so only what
    // the steps since the base touched stays.
    let aggregate: BTreeMap<String, [u8; 32]> = base
        .documents
        .iter()
        .filter(|(path, _)| *path != "Gone.java")
        .map(|(path, hash)| (path.clone(), *hash))
        .collect();
    base.apply(&[], &[], &["Gone.java".into(), "B.java".into()]);
    let reemitted = base.reemitted(&aggregate, &|_| false);
    assert_eq!(reemitted.into_iter().collect::<Vec<_>>(), ["A.java"]);
}

#[test]
fn gradle_full_recompilations_name_their_task() {
    let task = |log: &str| scan_text(log).full_recompile.map(|(task, _)| task);
    let log = "> Task :compileJava\nTask ':compileJava' is not up-to-date because:\n  Input property '$1' file /x/build/resources/main/META-INF/build-info.properties has changed.\nThe input changes require a full rebuild for incremental task ':compileJava'.\n";
    assert_eq!(task(log).as_deref(), Some(":compileJava"));
    let log = "> Task :lib:compileJava\nFull recompilation is required because no incremental change information is available.\n";
    assert_eq!(task(log).as_deref(), Some(":lib:compileJava"));
    let incremental =
        "> Task :compileJava\nIncremental compilation of 2 classes completed in 0.1 secs.\n";
    assert_eq!(task(incremental), None);
    let busy = scan_text(
        "Timeout waiting to lock journal cache. It is currently in use by another Gradle instance.",
    );
    assert!(busy.busy);
    let failed = scan_text("> Task :compileJava FAILED\nCompilation failed\n");
    assert!(!failed.busy);
    assert_eq!(failed.failed, ["> Task :compileJava FAILED"]);
    // The tail keeps the last lines only.
    let long: String = (0..50).map(|i| format!("line {i}\n")).collect();
    let tail = scan_text(&long).tail;
    assert_eq!(tail.len(), 20);
    assert_eq!(tail.back().map(String::as_str), Some("line 49"));
}

#[test]
fn a_delta_artifact_keeps_every_other_field_byte_for_byte() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("all.scip");
    let bytes = index(&[("A.java", "a"), ("B.java", "b"), ("C.java", "c")]);
    fs::write(&source, &bytes).unwrap();
    let fields = scan_index(&source).unwrap();
    let documents: Vec<(String, [u8; 32])> =
        fields.iter().filter_map(|f| f.document.clone()).collect();
    assert_eq!(
        documents,
        [
            ("A.java".to_owned(), sha(&document("A.java", "a"))),
            ("B.java".to_owned(), sha(&document("B.java", "b"))),
            ("C.java".to_owned(), sha(&document("C.java", "c"))),
        ]
    );
    let output = dir.path().join("delta.scip");
    let keep: BTreeSet<String> = ["C.java".to_owned(), "A.java".to_owned()].into();
    write_selected(&source, &fields, &keep, &output).unwrap();
    assert_eq!(
        fs::read(&output).unwrap(),
        index(&[("A.java", "a"), ("C.java", "c")])
    );
    // A truncated index is refused.
    fs::write(&source, &bytes[..bytes.len() - 3]).unwrap();
    assert!(scan_index(&source).is_err());
}

/// A zip archive of `entries` (`(name, bytes, deflated)`), after `prefix`, with offsets relative
/// to the archive's own start as a shell-prefixed jar has them.
fn zip(prefix: &[u8], entries: &[(&str, &[u8], bool)]) -> Vec<u8> {
    let mut archive = Vec::new();
    let mut central = Vec::new();
    for (name, data, deflated) in entries {
        let mut crc = flate2::Crc::new();
        crc.update(data);
        let body = if *deflated {
            let mut encoder =
                flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
            std::io::Write::write_all(&mut encoder, data).unwrap();
            encoder.finish().unwrap()
        } else {
            data.to_vec()
        };
        let method: u16 = if *deflated { 8 } else { 0 };
        let offset = archive.len() as u32;
        let header = |out: &mut Vec<u8>, central_entry: bool| {
            out.extend_from_slice(
                &if central_entry {
                    0x0201_4b50_u32
                } else {
                    0x0403_4b50
                }
                .to_le_bytes(),
            );
            if central_entry {
                out.extend_from_slice(&20_u16.to_le_bytes());
            }
            out.extend_from_slice(&20_u16.to_le_bytes());
            out.extend_from_slice(&0_u16.to_le_bytes());
            out.extend_from_slice(&method.to_le_bytes());
            out.extend_from_slice(&[0; 4]);
            out.extend_from_slice(&crc.sum().to_le_bytes());
            out.extend_from_slice(&(body.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0_u16.to_le_bytes());
            if central_entry {
                // Comment length, disk, internal and external attributes.
                out.extend_from_slice(&[0; 10]);
                out.extend_from_slice(&offset.to_le_bytes());
            }
            out.extend_from_slice(name.as_bytes());
        };
        header(&mut archive, false);
        archive.extend_from_slice(&body);
        header(&mut central, true);
    }
    let cd_offset = archive.len() as u32;
    archive.extend_from_slice(&central);
    archive.extend_from_slice(&0x0605_4b50_u32.to_le_bytes());
    archive.extend_from_slice(&[0; 4]);
    archive.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    archive.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    archive.extend_from_slice(&(central.len() as u32).to_le_bytes());
    archive.extend_from_slice(&cd_offset.to_le_bytes());
    archive.extend_from_slice(&0_u16.to_le_bytes());
    let mut out = prefix.to_vec();
    out.extend_from_slice(&archive);
    out
}

#[test]
fn the_launchers_embedded_jars_are_read_through_its_shell_prefix() {
    let plugin = b"gradle plugin bytes".repeat(40);
    let javac = b"javac plugin".to_vec();
    let launcher = zip(
        b"#!/usr/bin/env sh\nexec java -jar \"$0\" \"$@\"\n",
        &[
            ("META-INF/MANIFEST.MF", b"Manifest-Version: 1.0\n", false),
            ("gradle-plugin.jar", &plugin, true),
            ("scip-plugin.jar", &javac, false),
        ],
    );
    let found = zip_entries(&launcher, &EMBEDDED).unwrap();
    assert_eq!(found["gradle-plugin.jar"], plugin);
    assert_eq!(found["scip-plugin.jar"], javac);
    // A missing entry is simply absent; a corrupt one is refused.
    let found = zip_entries(&launcher, &["other.jar"]).unwrap();
    assert!(found.is_empty());
    let mut corrupt = launcher.clone();
    let at = corrupt
        .windows(b"javac plugin".len())
        .position(|w| w == b"javac plugin")
        .unwrap();
    corrupt[at] ^= 1;
    assert!(zip_entries(&corrupt, &EMBEDDED).is_err());
    assert!(zip_entries(b"not a zip", &EMBEDDED).is_err());
}

#[test]
fn shards_name_the_sources_they_stand_for() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("META-INF/scip");
    for shard in [
        "src/main/java/A.java.scip",
        "build/generated/G.java.scip",
        "x/notes.txt",
    ] {
        let path = root.join(shard);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"").unwrap();
    }
    assert_eq!(
        shards(&root).unwrap(),
        ["build/generated/G.java", "src/main/java/A.java"]
    );
    assert!(shards(&dir.path().join("absent")).unwrap().is_empty());
}

#[test]
fn a_cancel_names_its_request() {
    assert_eq!(
        is_cancel(r#"{"v":1,"op":"cancel","id":"abc"}"#).as_deref(),
        Some("abc")
    );
    assert_eq!(is_cancel(r#"{"v":1,"op":"full","id":"abc"}"#), None);
    assert_eq!(is_cancel("not json"), None);
}

#[test]
fn daemons_are_enrolled_from_the_servers_registry() {
    assert_eq!(registry_pid("daemon-75132.out.log"), Some(75132));
    assert_eq!(registry_pid("daemon-0.out.log"), None);
    assert_eq!(registry_pid("registry.bin"), None);
    let dir = tempfile::tempdir().unwrap();
    let daemons = Daemons::new(dir.path().to_path_buf());
    assert!(daemons.alive().is_empty());
    // A daemon's log appears when it starts: it is enrolled at the next look, while it lives.
    let version = dir.path().join("9.9.3");
    fs::create_dir_all(&version).unwrap();
    let pid = std::process::id() as i32;
    fs::write(version.join(format!("daemon-{pid}.out.log")), b"").unwrap();
    assert_eq!(daemons.alive(), [pid]);
}

#[test]
fn a_malformed_or_oversized_index_is_refused_before_it_is_read() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bad.scip");
    // A document field whose length runs past the file, and one past u64.
    let mut bytes = vec![0x12];
    bytes.extend_from_slice(&[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01]);
    fs::write(&path, &bytes).unwrap();
    assert!(scan_index(&path).is_err());
    fs::write(&path, [0x12, 0x7f, 0x0a]).unwrap();
    assert!(scan_index(&path).is_err());
    // Over the artifact bound, before anything is parsed.
    fs::write(&path, vec![0_u8; 64]).unwrap();
    assert!(check_artifact(&path, 64).is_ok());
    assert_eq!(
        check_artifact(&path, 63).unwrap_err().to_string(),
        "limit_exceeded: producer artifact bytes"
    );
}
