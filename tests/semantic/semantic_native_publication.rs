#![cfg(feature = "test-support")]
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    process::{Command, Stdio},
};
use tempfile::Builder;
use trellis::store::topology::TopologyRoots;

use crate::semantic_batch_support;
use semantic_batch_support::{BatchFixture, DocSpec};

/// Writes a reference-producer batch of hand-built artifacts into the fresh directory
/// `root/<dir>`. Each artifact is `(language, covered paths, SCIP bytes)`; `excluded` entries
/// are `(language, path, reason)`. Returns the descriptor path and its SHA-256.
fn write_batch(
    index_db: &Path,
    root: &Path,
    producer: &str,
    artifacts: &[(&str, &[&str], Vec<u8>)],
    excluded: &[(&str, &str, &'static str)],
    dir: &str,
) -> (std::path::PathBuf, String) {
    let fixture = BatchFixture::from_published(index_db, root);
    let mut fixture = if producer == "trellis-synthetic-scip" {
        fixture.synthetic()
    } else {
        fixture.reference(producer)
    };
    for (language, paths, bytes) in artifacts {
        let ordinal = fixture.artifact(
            language,
            paths.iter().map(|path| DocSpec::new(path)).collect(),
        );
        fixture.override_artifact_raw(ordinal, bytes.clone());
    }
    for (language, path, reason) in excluded {
        fixture.exclude(language, path, reason);
    }
    fixture.write(&root.join(dir))
}

fn import_args<'a>(root: &'a str, descriptor: &'a str, sha: &'a str) -> [&'a str; 8] {
    [
        "semantic",
        "import",
        "--workspace",
        root,
        "--batch",
        descriptor,
        "--batch-sha256",
        sha,
    ]
}

fn cli(home: &Path) -> Command {
    let mut cmd = trellis::testing::owned(Command::new(env!("CARGO_BIN_EXE_trellis")));
    cmd.env("HOME", home)
        .env("TRELLIS_TEST_DAEMON_PID_FILE", home.join("daemon.pid"))
        .env(crate::child::DAEMON_STDERR, home.join("daemon.stderr"));
    if home.join("full-oracle").exists() {
        cmd.env("TRELLIS_TEST_LOCAL_FULL_ORACLE", "1");
        cmd.env(
            "TRELLIS_TEST_LOCAL_WORK_COUNTS_FILE",
            home.join("work-counts.json"),
        );
    }
    if home.join("force-full").exists() {
        cmd.env("TRELLIS_TEST_FORCE_FULL_REJOIN", "1");
    }
    if home.join("work-counts").exists() {
        cmd.env(
            "TRELLIS_TEST_LOCAL_WORK_COUNTS_FILE",
            home.join("work-counts.json"),
        );
    }
    cmd.env_remove("XDG_CACHE_HOME")
        .env_remove("XDG_DATA_HOME")
        .stdin(Stdio::null());
    cmd
}
fn run(home: &Path, args: &[&str]) -> Value {
    use std::io::{Read, Seek};
    let mut stdout = tempfile::tempfile_in(home).unwrap();
    let mut stderr = tempfile::tempfile_in(home).unwrap();
    let mut child = cli(home)
        .args(args)
        .stdout(stdout.try_clone().unwrap())
        .stderr(stderr.try_clone().unwrap())
        .spawn()
        .unwrap();
    trellis::testing::wait_until("CLI completion", || child.try_wait().unwrap().is_some());
    let status = child.wait().unwrap();
    let mut output = std::process::Output {
        status,
        stdout: Vec::new(),
        stderr: Vec::new(),
    };
    stderr.rewind().unwrap();
    stderr.read_to_end(&mut output.stderr).unwrap();
    stdout.rewind().unwrap();
    stdout.read_to_end(&mut output.stdout).unwrap();
    crate::child::cli_json_with(
        &output,
        format_args!("trellis {}", args.first().copied().unwrap_or_default()),
        Some(&home.join("daemon.stderr")),
    )
}
/// Native N completes the CLI index request; wait for the daemon's bounded semantic S.
fn caught_up(store: &trellis::store::Store, reply: &Value) -> trellis::model::IndexPin {
    let native: trellis::model::IndexPin =
        serde_json::from_value(reply["publishedRevision"].clone()).unwrap();
    trellis::testing::wait_until("semantic catch-up", || {
        !store.semantic_catch_up_pending_for_tests().unwrap()
    });
    let head = store.index_baseline().unwrap();
    assert_eq!(head.index_generation, native.index_generation);
    assert!(head.index_revision >= native.index_revision);
    head
}
/// The daemon writes S's work counts right after the S commit that clears the target; wait
/// for the file that names exactly that S pin.
fn work_counts(home: &Path, pin: trellis::model::IndexPin) -> Value {
    let path = home.join("work-counts.json");
    let mut work = Value::Null;
    trellis::testing::wait_until("S work counts", || {
        work = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or(Value::Null);
        work["indexPin"] == serde_json::to_value(pin).unwrap()
    });
    work
}

#[test]
fn retry_admission_retries_typed_busy_after_the_owner_releases() {
    use trellis::store::{Store, topology::WorkspaceIdentity};
    let state = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("lib.rs"), "fn example() {}\n").unwrap();
    let identity = WorkspaceIdentity::discover(Some(root.path()), root.path()).unwrap();
    let roots =
        TopologyRoots::isolated_for_tests(state.path().join("cache"), state.path().join("data"));
    drop(trellis::testing::retry_admission(|| {
        Store::open(
            roots.clone(),
            WorkspaceIdentity::discover(Some(root.path()), root.path()).unwrap(),
        )
    }));
    let mut exclusive = Some(roots.index_use_exclusive_existing(&identity).unwrap());
    let mut attempts = 0;
    let store = trellis::testing::retry_admission(|| {
        attempts += 1;
        let opened = Store::open(
            roots.clone(),
            WorkspaceIdentity::discover(Some(root.path()), root.path()).unwrap(),
        );
        if attempts == 1 {
            assert!(
                opened
                    .as_ref()
                    .is_err_and(trellis::store::cli_read_retryable_contention)
            );
            drop(exclusive.take());
        }
        opened
    });
    assert_eq!(attempts, 2);
    drop(store);
}

#[test]
fn retry_admission_does_not_retry_other_errors() {
    let mut attempts = 0;
    let failure = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        trellis::testing::retry_admission::<()>(|| {
            attempts += 1;
            Err(anyhow::anyhow!("corrupt: fixture"))
        });
    }));
    assert!(failure.is_err());
    assert_eq!(attempts, 1);
}

fn copy_seed(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    fs::set_permissions(to, fs::metadata(from).unwrap().permissions()).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_seed(&entry.path(), &target);
        } else if entry.file_type().unwrap().is_file() {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn selected_case(change_b: &str) {
    use protobuf::{EnumOrUnknown, Message};
    let synthetic = change_b == "oracle_fork_synthetic";
    let producer_name = if synthetic {
        "trellis-synthetic-scip"
    } else {
        "scip-typescript"
    };
    let add_unrequested_document = matches!(
        change_b,
        "corrupt_capture_new_document" | "two_producers_new_document"
    );
    let over_old_cap = change_b == "oracle_fork_over_old_cap";
    let change_b = match change_b {
        "corrupt_capture_new_document" => "corrupt_capture",
        "two_producers_new_document" => "two_producers",
        "oracle_fork_over_old_cap" => "oracle_fork_body",
        other => other,
    };
    let temp = Builder::new()
        .prefix("semantic-two-")
        .tempdir_in("/tmp")
        .unwrap();
    let home = temp.path().join("home");
    fs::create_dir(&home).unwrap();
    if change_b.starts_with("oracle_") {
        fs::write(home.join("full-oracle"), b"1").unwrap();
    }
    let root = temp.path().join("checkout");
    fs::create_dir(&root).unwrap();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join(".gitignore"), ".trellis-semantic-batch*/\n").unwrap();
    let fused_alias = matches!(
        change_b,
        "oracle_fork_fused_target_lost" | "oracle_fork_fused_beside_lost_target"
    );
    let a = if fused_alias {
        "function run(){ target(); }\nconst alias = target;\n"
    } else {
        "function run(){ target(); }\n"
    };
    let b = "function target(){ return 1; }\n";
    fs::write(root.join("src/A.js"), a).unwrap();
    fs::write(root.join("src/B.js"), b).unwrap();
    if matches!(
        change_b,
        "two_producers"
            | "oracle_two_producers"
            | "oracle_fork_two_producers"
            | "oracle_fork_healthy_two_producers"
            | "oracle_fork_staggered_producers"
    ) {
        fs::write(root.join("src/C.py"), "def helper(): return 1\n").unwrap();
    }
    let root = fs::canonicalize(root).unwrap();
    let root_string = root.to_str().unwrap();
    let mut private_stage_daemon = if change_b == "selected_private_stage" {
        let mut child = cli(&home)
            .arg("daemon")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        trellis::testing::wait_until("private-stage daemon election", || {
            assert!(
                child.try_wait().unwrap().is_none(),
                "fixture daemon exited before election"
            );
            fs::read_to_string(home.join("daemon.pid"))
                .is_ok_and(|marker| marker == child.id().to_string())
        });
        Some(child)
    } else {
        None
    };
    let indexed = run(&home, &["index", "--workspace", root_string]);
    let r1: trellis::model::IndexPin =
        serde_json::from_value(indexed["publishedRevision"].clone()).unwrap();
    let roots = TopologyRoots::isolated_for_tests(
        if cfg!(target_os = "macos") {
            home.join("Library/Caches/dev.squashmerge.trellis")
        } else {
            home.join(".cache/trellis")
        },
        if cfg!(target_os = "macos") {
            home.join("Library/Application Support/dev.squashmerge.trellis")
        } else {
            home.join(".local/share/trellis")
        },
    );
    let identity =
        trellis::store::topology::WorkspaceIdentity::discover(Some(&root), &root).unwrap();
    let index_db = roots.index_db(&identity);
    let store = trellis::testing::retry_admission(|| {
        trellis::store::Store::open(
            roots.clone(),
            trellis::store::topology::WorkspaceIdentity::discover(Some(&root), &root)?,
        )
    });
    let (native, _) = store.retained_native_snapshot_at(r1).unwrap();
    let mut binary = scip::types::Index::new();
    for (path, text) in [("src/A.js", a), ("src/B.js", b)] {
        let mut doc = scip::types::Document::new();
        doc.relative_path = path.into();
        doc.language = "javascript".into();
        doc.position_encoding = EnumOrUnknown::from_i32(if synthetic { 1 } else { 2 });
        let start = text.find("target").unwrap();
        let mut occurrence = scip::types::Occurrence::new();
        occurrence.range = vec![0, start as i32, (start + 6) as i32];
        occurrence.symbol = "pkg target.".into();
        occurrence.symbol_roles = if path.ends_with("A.js") { 0 } else { 1 };
        occurrence.syntax_kind = EnumOrUnknown::from_i32(0);
        if path.ends_with("A.js") {
            occurrence.enclosing_range = vec![0, start as i32, (start + 8) as i32];
            let start = text.find("run").unwrap();
            let mut independent = scip::types::Occurrence::new();
            independent.range = vec![0, start as i32, (start + 3) as i32];
            independent.symbol = "pkg run.".into();
            independent.symbol_roles = 1;
            independent.syntax_kind = EnumOrUnknown::from_i32(0);
            doc.occurrences.push(independent);
            let mut info = scip::types::SymbolInformation::new();
            info.symbol = "pkg run.".into();
            info.kind = EnumOrUnknown::from_i32(26);
            info.display_name = "run".into();
            doc.symbols.push(info);
        } else {
            let mut info = scip::types::SymbolInformation::new();
            info.symbol = "pkg target.".into();
            info.kind = EnumOrUnknown::from_i32(26);
            info.display_name = "target".into();
            doc.symbols.push(info);
        }
        doc.occurrences.push(occurrence);
        binary.documents.push(doc);
    }
    if matches!(
        change_b,
        "unmatched_both" | "oracle_unmatched_both" | "oracle_fork_unmatched_both"
    ) {
        let mut claim = scip::types::Occurrence::new();
        claim.range = vec![0, 0, 8];
        claim.symbol = "unmatched0#".into();
        claim.symbol_roles = 0;
        binary.documents[0].occurrences.push(claim);
    }
    if matches!(
        change_b,
        "duplicate_call_claims"
            | "contradictory_calls"
            | "oracle_duplicate_call_claims"
            | "oracle_contradictory_calls"
            | "oracle_fork_duplicate_call_claims"
            | "oracle_fork_contradictory_calls"
    ) {
        let mut repeated = binary.documents[0]
            .occurrences
            .iter()
            .find(|occurrence| occurrence.symbol == "pkg target.")
            .unwrap()
            .clone();
        if matches!(
            change_b,
            "contradictory_calls"
                | "oracle_contradictory_calls"
                | "oracle_fork_contradictory_calls"
        ) {
            repeated.symbol = "external pkg other.".into();
        } else {
            repeated.syntax_kind = EnumOrUnknown::from_i32(1);
        }
        binary.documents[0].occurrences.push(repeated);
    }
    if change_b == "zero_claims" {
        for document in &mut binary.documents {
            document.occurrences.clear();
            document.symbols.clear();
        }
    }
    if fused_alias {
        // Two claims of one reference site, on a span that is no call: the second proof fuses
        // into the first one's row.
        let symbols: &[&str] = if change_b == "oracle_fork_fused_target_lost" {
            &["pkg target.", "external pkg other."]
        } else {
            // This row stands on no absent target: only the call in `run` loses its own.
            &["external pkg one.", "external pkg other."]
        };
        for symbol in symbols {
            let mut claim = scip::types::Occurrence::new();
            claim.range = vec![1, 14, 20];
            claim.symbol = (*symbol).into();
            claim.symbol_roles = 0;
            binary.documents[0].occurrences.push(claim);
        }
    }
    let exclusion_reason = match change_b {
        "partial_empty_covered" => Some("notRequested"),
        "partial_not_requested" | "oracle_fork_not_requested" => Some("notRequested"),
        "partial_unsupported"
        | "oracle_partial_unsupported"
        | "oracle_fork_partial_unsupported" => Some("unsupported"),
        "partial_failed" | "caller_failed" | "oracle_fork_failed_exclusion" => Some("failed"),
        _ => None,
    };
    let partial = exclusion_reason.is_some();
    let (covered_path, excluded_path) = if change_b == "caller_failed" {
        ("src/B.js", "src/A.js")
    } else {
        ("src/A.js", "src/B.js")
    };
    if partial {
        binary.documents.retain(|d| d.relative_path == covered_path);
        if change_b == "partial_empty_covered" {
            binary.documents[0].occurrences.clear();
            binary.documents[0].symbols.clear();
        }
    }
    if over_old_cap {
        // Presentation text costs no facts, so the artifact is large and the join stays small.
        binary.documents[0].symbols[0].documentation = vec!["d".repeat(1 << 20); 65];
    }
    let bytes = binary.write_to_bytes().unwrap();
    assert!(!over_old_cap || bytes.len() > 64 << 20);
    let covered: &[&str] = if partial {
        &[covered_path]
    } else {
        &["src/A.js", "src/B.js"]
    };
    let excluded: Vec<(&str, &str, &'static str)> = exclusion_reason
        .map(|reason| ("javascript", excluded_path, reason))
        .into_iter()
        .collect();
    let (descriptor_path, digest) = write_batch(
        &index_db,
        &root,
        producer_name,
        &[("javascript", covered, bytes.clone())],
        &excluded,
        ".trellis-semantic-batch",
    );
    let descriptor = descriptor_path.display().to_string();
    let args = import_args(root_string, &descriptor, &digest);
    let mut digests = std::collections::BTreeMap::from([(producer_name, digest.clone())]);
    let imported = run(&home, &args);
    let imported = if matches!(
        change_b,
        "two_producers"
            | "oracle_two_producers"
            | "oracle_fork_two_producers"
            | "oracle_fork_healthy_two_producers"
            | "oracle_fork_staggered_producers"
    ) {
        if change_b == "oracle_fork_staggered_producers" {
            // The next batch captures bytes this one holds as stale.
            fs::write(root.join("src/B.js"), "function target(){ return 2; }\n").unwrap();
            caught_up(&store, &run(&home, &["index", "--workspace", root_string]));
        }
        let mut python_binary = scip::types::Index::new();
        let mut doc = scip::types::Document::new();
        doc.relative_path = "src/C.py".into();
        doc.language = "python".into();
        // Pyrefly counts Unicode scalar values (#1506).
        doc.position_encoding = EnumOrUnknown::from_i32(3);
        let mut definition = scip::types::Occurrence::new();
        definition.range = vec![0, 4, 10];
        definition.symbol = "scip-python pkg helper().".into();
        definition.symbol_roles = 1;
        doc.occurrences.push(definition);
        python_binary.documents.push(doc);
        let (python_descriptor, python_digest) = write_batch(
            &index_db,
            &root,
            "pyrefly",
            &[(
                "python",
                &["src/C.py"],
                python_binary.write_to_bytes().unwrap(),
            )],
            &[],
            ".trellis-semantic-batch-python",
        );
        digests.insert("pyrefly", python_digest.clone());
        run(
            &home,
            &import_args(
                root_string,
                &python_descriptor.display().to_string(),
                &python_digest,
            ),
        )
    } else {
        imported
    };
    // An explicit import completes at its semantic commit; any catch-up it left follows.
    let mut prior = caught_up(&store, &imported);
    let mut prior_semantic = store.semantic_at(prior).unwrap();
    let accepted_artifact_hash = store.selected_raw_inputs_at(prior).unwrap()[0].captures[0]
        .artifact_hash
        .clone();
    if !matches!(change_b, "zero_claims" | "partial_empty_covered") {
        assert!(
            !prior_semantic.provenance.is_empty(),
            "fixture must select a proven anchor"
        );
    }
    let unchanged: trellis::model::IndexPin =
        caught_up(&store, &run(&home, &["index", "--workspace", root_string]));
    assert_eq!(unchanged, prior);
    assert_eq!(
        store.semantic_at(prior).unwrap().provenance,
        prior_semantic.provenance
    );
    if change_b == "oracle_fork_successive_local" {
        fs::write(root.join("src/B.js"), "function target(){ return 2; }\n").unwrap();
        prior = caught_up(&store, &run(&home, &["index", "--workspace", root_string]));
        prior_semantic = store.semantic_at(prior).unwrap();
        assert!(
            prior_semantic
                .provenance
                .iter()
                .any(|proof| proof.document.path == "src/A.js" && proof.derived_from.is_some()),
            "first LOCAL did not preserve selected r1 evidence: {prior_semantic:?}"
        );
    }
    let (fork_home, store) = if change_b.starts_with("oracle_fork_") {
        let pid: i32 = fs::read_to_string(home.join("daemon.pid"))
            .unwrap()
            .parse()
            .unwrap();
        assert!(
            trellis::testing::signal_daemon_marker(&home.join("daemon.pid"), libc::SIGTERM)
                .unwrap()
        );
        trellis::testing::wait_until("seed daemon exit", || {
            !trellis::testing::process_running(pid)
        });
        if matches!(
            change_b,
            "oracle_fork_restored_b" | "oracle_fork_retained_target"
        ) {
            fs::write(root.join("src/B.js"), "function target(){ return 2; }\n").unwrap();
        }
        if change_b == "oracle_fork_successive_local" {
            fs::write(root.join("src/B.js"), "function target(){ return 3; }\n").unwrap();
        }
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let options = trellis::indexer::IndexOptions::new(root.clone());
        let (graph, native, capture) =
            trellis::indexer::index_workspace_bundle(&options, store.root_id(), &cancel, |_| {})
                .unwrap();
        let leader = store.publication_for_tests().unwrap();
        let native_seed = store
            .publish_native_recovery_for_tests(&graph, &capture, &native, &leader, &cancel)
            .unwrap();
        drop(leader);
        let seeded = store.catch_up_semantic_for_tests(&cancel).unwrap();
        assert!(seeded.index_revision >= native_seed.index_revision);
        assert!(native_seed.index_revision > prior.index_revision);
        let store = if change_b == "oracle_fork_raw_replacement" {
            let mut extra = scip::types::Occurrence::new();
            extra.range = vec![0, 0, 8];
            extra.symbol = "unmatched0#".into();
            extra.symbol_roles = 0;
            binary.documents[0].occurrences.push(extra);
            let bytes = binary.write_to_bytes().unwrap();
            drop(store);
            run(&home, &["index", "--workspace", root_string]);
            let (replacement, replacement_digest) = write_batch(
                &index_db,
                &root,
                "scip-typescript",
                &[("javascript", &["src/A.js", "src/B.js"], bytes)],
                &[],
                ".trellis-semantic-batch-replacement",
            );
            digests.insert(producer_name, replacement_digest.clone());
            let imported = run(
                &home,
                &import_args(
                    root_string,
                    &replacement.display().to_string(),
                    &replacement_digest,
                ),
            );
            prior = serde_json::from_value(imported["publishedRevision"].clone()).unwrap();
            let pid: i32 = fs::read_to_string(home.join("daemon.pid"))
                .unwrap()
                .parse()
                .unwrap();
            assert!(
                trellis::testing::signal_daemon_marker(&home.join("daemon.pid"), libc::SIGTERM)
                    .unwrap()
            );
            trellis::testing::wait_until("replacement daemon exit", || {
                !trellis::testing::process_running(pid)
            });
            let roots = TopologyRoots::isolated_for_tests(
                if cfg!(target_os = "macos") {
                    home.join("Library/Caches/dev.squashmerge.trellis")
                } else {
                    home.join(".cache/trellis")
                },
                if cfg!(target_os = "macos") {
                    home.join("Library/Application Support/dev.squashmerge.trellis")
                } else {
                    home.join(".local/share/trellis")
                },
            );
            trellis::testing::retry_admission(|| {
                trellis::store::Store::open(
                    roots.clone(),
                    trellis::store::topology::WorkspaceIdentity::discover(Some(&root), &root)?,
                )
            })
        } else {
            prior = seeded;
            store
        };
        prior_semantic = store.semantic_at(prior).unwrap();
        if change_b == "oracle_fork_raw_replacement" {
            assert_ne!(
                store.selected_raw_inputs_at(prior).unwrap()[0].captures[0].artifact_hash,
                accepted_artifact_hash,
                "the replacement must select a distinct authenticated raw artifact",
            );
        }
        assert!(
            prior_semantic
                .provenance
                .iter()
                .any(|proof| proof.derived_from.is_some())
        );
        let fork = temp.path().join("fork-home");
        copy_seed(&home, &fork);
        fs::remove_file(fork.join("full-oracle")).unwrap();
        fs::write(fork.join("force-full"), b"1").unwrap();
        // Compare production LOCAL output with the independent FULL fork. An
        // in-process oracle must not change the branch being compared.
        fs::remove_file(home.join("full-oracle")).unwrap();
        fs::write(home.join("work-counts"), b"1").unwrap();
        drop(store);
        let roots = TopologyRoots::isolated_for_tests(
            if cfg!(target_os = "macos") {
                home.join("Library/Caches/dev.squashmerge.trellis")
            } else {
                home.join(".cache/trellis")
            },
            if cfg!(target_os = "macos") {
                home.join("Library/Application Support/dev.squashmerge.trellis")
            } else {
                home.join(".local/share/trellis")
            },
        );
        (
            Some(fork),
            trellis::testing::retry_admission(|| {
                trellis::store::Store::open(
                    roots.clone(),
                    trellis::store::topology::WorkspaceIdentity::discover(Some(&root), &root)?,
                )
            }),
        )
    } else {
        (None, store)
    };
    if change_b == "oracle_fork_missing_raw_key" {
        let capture_id = store.selected_raw_inputs_at(prior).unwrap()[0].captures[0].capture_id;
        store
            .with_index_sql_for_tests(|db| {
                assert_eq!(db.execute(
                "DELETE FROM semantic_raw_documents WHERE capture_id=?1 AND path='src/A.js'",
                [capture_id],
            )?,1);
                Ok(())
            })
            .unwrap();
        if let Some(fork) = &fork_home {
            copy_seed(&home, fork);
            let _ = fs::remove_file(fork.join("full-oracle"));
        }
    }
    if change_b == "retained_native_header_corruption" {
        let pid: i32 = fs::read_to_string(home.join("daemon.pid"))
            .unwrap()
            .parse()
            .unwrap();
        assert!(
            trellis::testing::signal_daemon_marker(&home.join("daemon.pid"), libc::SIGTERM)
                .unwrap()
        );
        trellis::testing::wait_until("fixture daemon exit", || {
            !trellis::testing::process_running(pid)
        });

        let raw = store.selected_raw_inputs_at(prior).unwrap().remove(0);
        let original_key = format!(
            "pin:v1:{}:{}",
            raw.captured_pin.index_generation, raw.captured_pin.index_revision
        );
        let original_vid: i64 = store
            .with_index_sql_for_tests(|db| {
                Ok(db.query_row(
                    "SELECT vid FROM revision_documents WHERE revision_id=?1 AND path='src/B.js'",
                    [&original_key],
                    |row| row.get(0),
                )?)
            })
            .unwrap();
        let options = trellis::indexer::IndexOptions::new(root.clone());
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let leader = store.publication_for_tests().unwrap();

        // First make the captured B version historical, so current-version
        // publication preflight cannot discover the corrupt row by coincidence.
        fs::write(root.join("src/B.js"), "function target(){ return 2; }\n").unwrap();
        let (graph, native, capture) =
            trellis::indexer::index_workspace_bundle(&options, store.root_id(), &cancel, |_| {})
                .unwrap();
        let clean_native = store
            .publish_native_recovery_for_tests(&graph, &capture, &native, &leader, &cancel)
            .unwrap();
        drop(leader);
        let clean_head = store.catch_up_semantic_for_tests(&cancel).unwrap();
        let leader = store.publication_for_tests().unwrap();
        assert!(clean_native.index_revision > prior.index_revision);
        assert!(
            store
                .semantic_at(clean_head)
                .unwrap()
                .provenance
                .iter()
                .any(|p| p.derived_from.is_some())
        );

        store
            .with_index_sql_for_tests(|db| {
                let current_vid: i64 = db.query_row(
                    "SELECT vid FROM revision_documents WHERE revision_id=?1 AND path='src/B.js'",
                    [format!(
                        "pin:v1:{}:{}",
                        clean_head.index_generation, clean_head.index_revision
                    )],
                    |row| row.get(0),
                )?;
                assert_ne!(current_vid, original_vid);
                let children: i64 = db.query_row(
                    "SELECT (SELECT count(*) FROM native_version_header_items WHERE vid=?1)
                      + (SELECT count(*) FROM native_version_parameters WHERE vid=?1)",
                    [original_vid],
                    |row| row.get(0),
                )?;
                assert_eq!(children, 0, "simple B header must have no child rows");
                // No foreign-key disabling: headers refer to declarations, but
                // declarations do not refer back to their required header.
                assert_eq!(
                    db.execute(
                        "DELETE FROM native_version_headers WHERE vid=?1 AND name='target'",
                        [original_vid],
                    )?,
                    1
                );
                Ok(())
            })
            .unwrap();

        fs::write(root.join("src/B.js"), "function target(){ return 3; }\n").unwrap();
        let (graph, native, capture) =
            trellis::indexer::index_workspace_bundle(&options, store.root_id(), &cancel, |_| {})
                .unwrap();
        // Native N does not read the captured native rows; semantic S does, and must fail
        // typed instead of publishing failed producer output.
        let native_pin = store
            .publish_native_recovery_for_tests(&graph, &capture, &native, &leader, &cancel)
            .unwrap();
        drop(leader);
        let error = store
            .catch_up_semantic_for_tests(&cancel)
            .expect_err("native retained-row corruption must not publish failed producer output");
        assert!(
            format!("{error:#}").contains("missing native header"),
            "{error:#}"
        );
        store.with_index_sql_for_tests(|db| {
            let head: i64 = db.query_row(
                "SELECT index_revision FROM index_metadata WHERE singleton=1", [], |row| row.get(0),
            )?;
            assert_eq!(head, native_pin.index_revision as i64);
            let newer: i64 = db.query_row(
                "SELECT count(*) FROM native_revisions WHERE published_index_revision>?1",
                [native_pin.index_revision as i64], |row| row.get(0),
            )?;
            let failed: i64 = db.query_row(
                "SELECT count(*) FROM semantic_coverage WHERE revision_id=?1 AND state='failed'",
                [format!("pin:v1:{}:{}", native_pin.index_generation, native_pin.index_revision + 1)],
                |row| row.get(0),
            )?;
            assert_eq!((newer, failed), (0, 0));
            Ok(())
        }).unwrap();
        return;
    }
    if change_b == "oracle_fork_healthy_two_producers" {
        let selected = store.selected_raw_inputs_at(prior).unwrap();
        assert_eq!(selected.len(), 2);
        assert!(selected.iter().all(|input| !input.proofs.is_empty()));
    }
    if matches!(
        change_b,
        "corrupt_capture" | "two_producers" | "oracle_two_producers" | "oracle_fork_two_producers"
    ) {
        if change_b != "corrupt_capture" {
            assert_eq!(store.selected_raw_inputs_at(prior).unwrap().len(), 2);
        }
        store.with_index_sql_for_tests(|db| {
            db.execute("UPDATE semantic_raw_captures SET binary_bytes=x'00' WHERE producer_id='scip-typescript'", [])?;
            Ok(())
        }).unwrap();
        if let Some(fork) = &fork_home {
            copy_seed(&home, fork);
            assert!(!fork.join("full-oracle").exists());
        }
    }
    if matches!(change_b, "oracle_retained_target" | "oracle_restored_b") {
        fs::write(root.join("src/B.js"), "function target(){ return 2; }\n").unwrap();
        prior = caught_up(&store, &run(&home, &["index", "--workspace", root_string]));
        prior_semantic = store.semantic_at(prior).unwrap();
    }
    if change_b == "native_before_catchup" {
        use trellis::{
            semantic_batch::{BatchLimits, testing::stage_and_join_admitted},
            semantic_evidence as semantic,
            semantic_import::DestinationMutations,
        };
        let pid: i32 = fs::read_to_string(home.join("daemon.pid"))
            .unwrap()
            .parse()
            .unwrap();
        assert!(
            trellis::testing::signal_daemon_marker(&home.join("daemon.pid"), libc::SIGTERM)
                .unwrap()
        );
        trellis::testing::wait_until("fixture daemon exit", || {
            !trellis::testing::process_running(pid)
        });
        drop(store);
        // Seed a fresh generation with the same direct extractor that will
        // publish LOCAL, rather than inheriting the CLI extractor's identity.
        let state = tempfile::tempdir_in(temp.path()).unwrap();
        let store = trellis::testing::retry_admission(|| {
            trellis::store::Store::open_for_tests(state.path(), &root)
        });
        let direct_index_db = TopologyRoots::isolated_for_tests(
            state.path().join("cache"),
            state.path().join("data"),
        )
        .index_db(
            &trellis::store::topology::WorkspaceIdentity::discover(Some(&root), &root).unwrap(),
        );
        let options = trellis::indexer::IndexOptions::new(root.clone());
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (graph, native, capture) =
            trellis::indexer::index_workspace_bundle(&options, store.root_id(), &cancel, |_| {})
                .unwrap();
        let leader = store.publication_for_tests().unwrap();
        store
            .publish_native(
                &graph,
                &capture,
                &native,
                &leader,
                store.index_baseline().unwrap(),
                &cancel,
            )
            .unwrap();
        drop(leader);
        let (direct_descriptor, direct_digest) = write_batch(
            &direct_index_db,
            &root,
            "scip-typescript",
            &[("javascript", &["src/A.js", "src/B.js"], bytes.clone())],
            &[],
            ".trellis-semantic-batch-direct",
        );
        let (mut admitted, joined, _) = stage_and_join_admitted(
            &store,
            &root,
            &direct_descriptor,
            &direct_digest,
            &BatchLimits::PRODUCTION,
            DestinationMutations::default(),
            &cancel,
        )
        .unwrap();
        let leader = store.publication_for_tests().unwrap();
        let prior = store
            .publish_semantic_batch(
                &joined,
                admitted.stage_mut(),
                joined.destination_pin(),
                &leader,
                &cancel,
            )
            .unwrap();
        let prior_semantic = store.semantic_at(prior).unwrap();
        assert!(!prior_semantic.provenance.is_empty());
        assert!(
            prior_semantic
                .provenance
                .iter()
                .all(|proof| proof.derived_from.is_some())
        );
        for path in ["src/A.js", "src/B.js"] {
            assert!(
                prior_semantic.coverage.iter().any(|row| {
                    row.document_path == path
                        && row.selected
                        && row.requested
                        && row.state == semantic::CoverageState::Complete
                }),
                "direct admission must select complete evidence for {path}: {prior_semantic:?}"
            );
        }
        assert_eq!(store.index_baseline().unwrap(), prior);
        assert_eq!(store.selected_raw_inputs_at(prior).unwrap().len(), 1);
        fs::write(root.join("src/B.js"), "function target(){ return 2; }\n").unwrap();
        let capture = trellis::capture::Capture::admit(&options, &cancel, &|_| {}).unwrap();
        let native = store
            .publish_local_for_tests(&options, &capture, &leader, &cancel)
            .unwrap();
        assert_ne!(native, prior);
        assert_eq!(store.index_baseline().unwrap(), native);
        assert_eq!(store.semantic_at(prior).unwrap(), prior_semantic);
        let projection = store
            .semantic_projection_at(native, "scip-typescript", "javascript", "src/B.js")
            .unwrap()
            .unwrap();
        assert_eq!(
            projection.semantic_status,
            trellis::model::SemanticStatus::CatchingUp
        );
        store
            .with_index_sql_for_tests(|db| {
                let newer: i64 = db.query_row(
                    "SELECT count(*) FROM native_revisions WHERE published_index_revision>?1",
                    [prior.index_revision as i64],
                    |row| row.get(0),
                )?;
                let failed: i64 = db.query_row(
                    "SELECT count(*) FROM semantic_coverage WHERE revision_id=?1 AND state='failed'",
                    [format!("pin:v1:{}:{}", prior.index_generation, prior.index_revision + 1)],
                    |row| row.get(0),
                )?;
                assert_eq!((newer, failed), (1, 0));
                Ok(())
            })
            .unwrap();
        return;
    }
    let fork_scenario = change_b
        .strip_prefix("oracle_fork_")
        .map(|name| format!("oracle_{name}"));
    match fork_scenario.as_deref().unwrap_or(change_b) {
        "selected_private_stage" => (),
        "oracle_retained_target" => {
            fs::write(root.join("src/C.js"), "function extra(){ return 2; }\n").unwrap()
        }
        "oracle_restored_b" => fs::write(root.join("src/B.js"), b).unwrap(),
        "oracle_successive_local" => {
            fs::write(root.join("src/B.js"), "function target(){ return 4; }\n").unwrap()
        }
        "oracle_deleted_a" => fs::remove_file(root.join("src/A.js")).unwrap(),
        "oracle_deleted_b" | "oracle_fused_target_lost" | "oracle_fused_beside_lost_target" => {
            fs::remove_file(root.join("src/B.js")).unwrap()
        }
        "oracle_not_requested" | "oracle_failed_exclusion" | "oracle_staggered_producers" => {
            fs::write(root.join("src/D.js"), "function extra(){ return 2; }\n").unwrap()
        }
        // Only the capture stat changes: the same bytes, a newer modification time.
        "oracle_touched_b" => fs::OpenOptions::new()
            .write(true)
            .open(root.join("src/B.js"))
            .unwrap()
            .set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(60))
            .unwrap(),
        "oracle_moved_a" => fs::rename(root.join("src/A.js"), root.join("src/D.js")).unwrap(),
        "oracle_moved_b" => fs::rename(root.join("src/B.js"), root.join("src/D.js")).unwrap(),
        "oracle_ambiguous_b" => fs::write(
            root.join("src/B.js"),
            "function target(){ return 1; }\nfunction target(){ return 2; }\n",
        )
        .unwrap(),
        "caller_failed" => {
            fs::write(root.join("src/C.js"), "function extra(){ return 1; }\n").unwrap()
        }
        "changed_a" | "oracle_changed_a" => fs::write(
            root.join("src/A.js"),
            "function run(){ target(); return 3; }\n",
        )
        .unwrap(),
        "missing_b" | "oracle_missing_b" => {
            fs::write(root.join("src/B.js"), "function other(){ return 2; }\n").unwrap()
        }
        "new_document" => {
            fs::write(root.join("src/C.js"), "function extra(){ return 2; }\n").unwrap()
        }
        _ => fs::write(root.join("src/B.js"), "function target(){ return 2; }\n").unwrap(),
    }
    if add_unrequested_document {
        fs::write(root.join("src/C.js"), "function extra(){ return 2; }\n").unwrap();
    }
    if change_b == "corrupt_rebaseline" {
        let pid: i32 = fs::read_to_string(home.join("daemon.pid"))
            .unwrap()
            .parse()
            .unwrap();
        assert!(
            trellis::testing::signal_daemon_marker(&home.join("daemon.pid"), libc::SIGTERM)
                .unwrap()
        );
        trellis::testing::wait_until("fixture daemon exit", || {
            !trellis::testing::process_running(pid)
        });
        store
            .with_index_sql_for_tests(|db| {
                db.execute("UPDATE index_metadata SET stats='not-json'", [])?;
                Ok(())
            })
            .unwrap();
        drop(store);
        let roots = TopologyRoots::isolated_for_tests(
            if cfg!(target_os = "macos") {
                home.join("Library/Caches/dev.squashmerge.trellis")
            } else {
                home.join(".cache/trellis")
            },
            if cfg!(target_os = "macos") {
                home.join("Library/Application Support/dev.squashmerge.trellis")
            } else {
                home.join(".local/share/trellis")
            },
        );
        let rebaselined = trellis::testing::retry_admission(|| {
            trellis::store::Store::open(
                roots.clone(),
                trellis::store::topology::WorkspaceIdentity::discover(Some(&root), &root)?,
            )
        });
        let options = trellis::indexer::IndexOptions::new(root.clone());
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (next, session) = trellis::index_coordinator::reconcile_workspace(
            &rebaselined,
            &options,
            &cancel,
            |_| {},
        )
        .unwrap();
        session.verify().unwrap();
        assert_ne!(next.index_generation, prior.index_generation);
        assert!(
            rebaselined
                .retained_native_snapshot_at(next)
                .unwrap()
                .0
                .revision
                .documents
                .len()
                >= 2
        );
        assert!(rebaselined.semantic_at(next).unwrap().coverage.is_empty());
        assert!(rebaselined.selected_raw_inputs_at(next).unwrap().is_empty());
        rebaselined
            .with_index_sql_for_tests(|db| {
                let selections: i64 = db.query_row(
                    "SELECT count(*) FROM semantic_revision_raw_selections",
                    [],
                    |row| row.get(0),
                )?;
                assert_eq!(selections, 0);
                for table in [
                    "semantic_raw_batches",
                    "semantic_raw_captures",
                    "semantic_raw_exclusions",
                ] {
                    let rows: i64 =
                        db.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                            row.get(0)
                        })?;
                    assert_eq!(rows, 0, "{table}");
                }
                Ok(())
            })
            .unwrap();
        return;
    }
    if change_b == "bad_candidate" {
        let pid: i32 = fs::read_to_string(home.join("daemon.pid"))
            .unwrap()
            .parse()
            .unwrap();
        assert!(
            trellis::testing::signal_daemon_marker(&home.join("daemon.pid"), libc::SIGTERM)
                .unwrap()
        );
        trellis::testing::wait_until("fixture daemon exit", || {
            !trellis::testing::process_running(pid)
        });
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let options = trellis::indexer::IndexOptions::new(root.clone());
        let (graph, mut native, capture) =
            trellis::indexer::index_workspace_bundle(&options, store.root_id(), &cancel, |_| {})
                .unwrap();
        native.revision.documents[0].content_hash = "bad-candidate-hash".into();
        let leader = store.publication_for_tests().unwrap();
        assert!(
            store
                .publish_native_recovery_for_tests(&graph, &capture, &native, &leader, &cancel)
                .is_err()
        );
        assert_eq!(store.index_baseline().unwrap(), prior);
        assert_eq!(store.semantic_at(prior).unwrap(), prior_semantic);
        store.with_index_sql_for_tests(|db| {
            let next: i64 = db.query_row("SELECT count(*) FROM native_revisions WHERE published_index_revision>?1", [prior.index_revision as i64], |row| row.get(0))?;
            let failed: i64 = db.query_row("SELECT count(*) FROM semantic_coverage WHERE revision_id=?1 AND state='failed'", [format!("pin:v1:{}:{}", prior.index_generation, prior.index_revision+1)], |row| row.get(0))?;
            assert_eq!((next, failed), (0, 0));
            Ok(())
        }).unwrap();
        return;
    }
    if change_b == "structural_corruption" {
        let pid: i32 = fs::read_to_string(home.join("daemon.pid"))
            .unwrap()
            .parse()
            .unwrap();
        assert!(
            trellis::testing::signal_daemon_marker(&home.join("daemon.pid"), libc::SIGTERM)
                .unwrap()
        );
        trellis::testing::wait_until("fixture daemon exit", || {
            !trellis::testing::process_running(pid)
        });
        store.with_index_sql_for_tests(|db| {
            db.pragma_update(None, "foreign_keys", "OFF")?;
            db.execute("DELETE FROM semantic_requested_producers WHERE revision_id=?1 AND id='scip-typescript'", [format!("pin:v1:{}:{}", prior.index_generation, prior.index_revision)])?;
            db.pragma_update(None, "foreign_keys", "ON")?;
            Ok(())
        }).unwrap();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let options = trellis::indexer::IndexOptions::new(root.clone());
        let (graph, native, capture) =
            trellis::indexer::index_workspace_bundle(&options, store.root_id(), &cancel, |_| {})
                .unwrap();
        let leader = store.publication_for_tests().unwrap();
        let error = store
            .publish_native_recovery_for_tests(&graph, &capture, &native, &leader, &cancel)
            .unwrap_err();
        assert!(
            error.to_string().contains("incompatible_index"),
            "{error:#}"
        );
        store.with_index_sql_for_tests(|db| {
            let revision: i64 = db.query_row("SELECT index_revision FROM index_metadata", [], |row| row.get(0))?;
            assert_eq!(revision, prior.index_revision as i64);
            let failed: i64 = db.query_row("SELECT count(*) FROM semantic_coverage WHERE revision_id=?1 AND state='failed'", [format!("pin:v1:{}:{}", prior.index_generation, prior.index_revision + 1)], |row| row.get(0))?;
            assert_eq!(failed, 0);
            Ok(())
        }).unwrap();
        return;
    }
    if change_b == "cancel_after" {
        assert!(
            trellis::testing::signal_daemon_marker(&home.join("daemon.pid"), libc::SIGKILL)
                .unwrap()
        );
        let options = trellis::indexer::IndexOptions::new(root.clone());
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let baseline = prior;
        assert_eq!(store.selected_raw_inputs_at(baseline).unwrap().len(), 1);
        let prior_native = store.retained_native_snapshot_at(baseline).unwrap();
        let prior_selected = store.selected_raw_inputs_at(baseline).unwrap();
        let search_snapshot = |db: &rusqlite::Connection| {
            let cards = db.prepare(
                "SELECT vid,syntax_id,card_text,card_hash,facts_json,terms FROM native_version_search_cards ORDER BY vid,syntax_id",
            )?.query_map([], |row| Ok((
                row.get::<_, i64>(0)?, row.get::<_, Vec<u8>>(1)?,
                row.get::<_, String>(2)?, row.get::<_, String>(3)?,
                row.get::<_, String>(4)?, row.get::<_, String>(5)?,
            )))?.collect::<rusqlite::Result<Vec<_>>>()?;
            let fts = db
                .prepare("SELECT rowid,vid,syntax_id,terms FROM head_search_fts ORDER BY rowid")?
                .query_map([], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, Vec<u8>>(2)?,
                        row.get::<_, String>(3)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok::<_, anyhow::Error>((cards, fts))
        };
        let prior_search = (change_b == "cancel_after")
            .then(|| store.with_index_sql_for_tests(search_snapshot).unwrap());
        let changed_b = if change_b == "cancel_after" {
            "function target(){ return \"rollback orchard\"; }\n"
        } else {
            "function target(){ return 3; }\n"
        };
        fs::write(root.join("src/B.js"), changed_b).unwrap();
        let cancelled = cancel.clone();
        let audit = store.clone();
        store.set_publication_before_commit_hook_for_tests(move || {
            let writes = audit.take_search_fts_writes_for_tests();
            assert!(
                writes
                    .iter()
                    .any(|(operation, _)| *operation == rusqlite::ffi::SQLITE_DELETE)
            );
            assert!(
                writes
                    .iter()
                    .any(|(operation, _)| *operation == rusqlite::ffi::SQLITE_INSERT)
            );
            cancelled.store(true, std::sync::atomic::Ordering::Release)
        });
        let (graph, native, capture) =
            trellis::indexer::index_workspace_bundle(&options, store.root_id(), &cancel, |_| {})
                .unwrap();
        if change_b == "cancel_after" {
            let changed = native
                .search_cards
                .iter()
                .find(|card| card.path == "src/B.js")
                .unwrap();
            let previous = prior_native
                .0
                .search_cards
                .iter()
                .find(|card| card.syntax_id == changed.syntax_id)
                .unwrap();
            assert_ne!(changed.card.text, previous.card.text);
        }
        let leader = store.publication_for_tests().unwrap();
        let result =
            store.publish_native_recovery_for_tests(&graph, &capture, &native, &leader, &cancel);
        assert!(result.is_err(), "expected cancellation");
        assert!(
            cancel.load(std::sync::atomic::Ordering::Acquire),
            "cancellation hook was not reached: {result:?}"
        );
        assert_eq!(
            store.retained_native_snapshot_at(baseline).unwrap(),
            prior_native
        );
        assert_eq!(
            format!("{:?}", store.selected_raw_inputs_at(baseline).unwrap()),
            format!("{prior_selected:?}")
        );
        assert_eq!(store.semantic_at(baseline).unwrap(), prior_semantic);
        if let Some(prior_search) = prior_search {
            assert_eq!(
                store.with_index_sql_for_tests(search_snapshot).unwrap(),
                prior_search
            );
        }
        store
            .with_index_sql_for_tests(|db| {
                let revision: i64 = db.query_row(
                    "SELECT index_revision FROM index_metadata WHERE singleton=1",
                    [],
                    |r| r.get(0),
                )?;
                assert_eq!(revision, baseline.index_revision as i64);
                let newer: i64 = db.query_row(
                    "SELECT count(*) FROM native_revisions WHERE published_index_revision>?1",
                    [revision],
                    |r| r.get(0),
                )?;
                assert_eq!(newer, 0);
                let next_semantic: i64 = db.query_row(
                    "SELECT count(*) FROM semantic_coverage WHERE revision_id=?1",
                    [format!(
                        "pin:v1:{}:{}",
                        baseline.index_generation,
                        baseline.index_revision + 1
                    )],
                    |r| r.get(0),
                )?;
                assert_eq!(next_semantic, 0);
                Ok(())
            })
            .unwrap();
        return;
    }
    if change_b == "selected_private_stage" {
        let mut child = private_stage_daemon.take().unwrap();
        assert_eq!(
            fs::read_to_string(home.join("daemon.pid")).unwrap(),
            child.id().to_string(),
            "CLI commands must have used the elected fixture daemon",
        );
        assert!(
            child.try_wait().unwrap().is_none(),
            "fixture daemon exited early"
        );
        assert_eq!(unsafe { libc::kill(child.id() as i32, libc::SIGTERM) }, 0);
        child.wait().unwrap();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let options = trellis::indexer::IndexOptions::new(root.clone());
        let capture = trellis::capture::Capture::admit(&options, &cancel, &|_| {}).unwrap();
        let stage = store
            .publish_private_stage_native_for_tests(&options, &capture, &cancel)
            .unwrap();
        assert_ne!(stage.pin.index_generation, prior.index_generation);
        assert!(stage.semantic.coverage.is_empty());
        assert_eq!(store.index_baseline().unwrap(), prior);
        assert_eq!(store.semantic_at(prior).unwrap(), prior_semantic);
        assert_eq!(store.selected_raw_inputs_at(prior).unwrap().len(), 1);
        return;
    }
    if change_b == "compatible_direct" {
        let pid: i32 = fs::read_to_string(home.join("daemon.pid"))
            .unwrap()
            .parse()
            .unwrap();
        assert!(
            trellis::testing::signal_daemon_marker(&home.join("daemon.pid"), libc::SIGTERM)
                .unwrap()
        );
        trellis::testing::wait_until("fixture daemon exit", || {
            !trellis::testing::process_running(pid)
        });
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let options = trellis::indexer::IndexOptions::new(root.clone());
        let (graph, native, capture) =
            trellis::indexer::index_workspace_bundle(&options, store.root_id(), &cancel, |_| {})
                .unwrap();
        let leader = store.publication_for_tests().unwrap();
        let native_next = store
            .publish_native_recovery_for_tests(&graph, &capture, &native, &leader, &cancel)
            .unwrap();
        drop(leader);
        let next = store.catch_up_semantic_for_tests(&cancel).unwrap();
        assert!(native_next.index_revision > prior.index_revision);
        let snapshot = store.semantic_at(next).unwrap();
        assert!(
            snapshot
                .provenance
                .iter()
                .any(|proof| proof.derived_from.is_some())
        );
        assert_eq!(store.selected_raw_inputs_at(next).unwrap().len(), 1);
        assert_eq!(store.semantic_at(prior).unwrap(), prior_semantic);
        return;
    }
    let index_args = if matches!(change_b, "full" | "oracle_fork_context") {
        vec![
            "index",
            "--workspace",
            root_string,
            "--max-file-bytes",
            "3145728",
        ]
    } else {
        vec!["index", "--workspace", root_string]
    };
    let next = caught_up(&store, &run(&home, &index_args));
    assert!(next.index_revision > prior.index_revision);
    let snapshot = store.semantic_at(next).unwrap();
    if change_b.starts_with("oracle_") {
        assert!(
            snapshot.coverage.iter().all(|row| row
                .diagnostic
                .as_deref()
                .is_none_or(|diagnostic| !diagnostic
                    .contains("differs from independent FULL rejoin oracle"))),
            "{change_b}: {snapshot:?}"
        );
    }
    if change_b.starts_with("oracle_fork_") {
        let work: Value = work_counts(&home, next);
        let (witnessed, fallbacks) = match change_b {
            "oracle_fork_body"
            | "oracle_fork_changed_a"
            | "oracle_fork_ambiguous_b"
            | "oracle_fork_partial_unsupported"
            | "oracle_fork_successive_local"
            | "oracle_fork_missing_b"
            | "oracle_fork_deleted_a"
            | "oracle_fork_deleted_b"
            | "oracle_fork_moved_a"
            | "oracle_fork_moved_b"
            | "oracle_fork_restored_b"
            | "oracle_fork_retained_target"
            | "oracle_fork_unmatched_both"
            | "oracle_fork_duplicate_call_claims"
            | "oracle_fork_contradictory_calls"
            | "oracle_fork_raw_replacement"
            | "oracle_fork_not_requested"
            | "oracle_fork_failed_exclusion"
            | "oracle_fork_touched_b" => (1, 0),
            "oracle_fork_healthy_two_producers" | "oracle_fork_staggered_producers" => (2, 0),
            // Bounded S decides per producer: the healthy one is witnessed, the corrupt one
            // falls back to FULL and fails authentication on its own.
            "oracle_fork_two_producers" => (1, 1),
            "oracle_fork_missing_raw_key"
            | "oracle_fork_synthetic"
            | "oracle_fork_fused_target_lost"
            // Bounded S declines the witness when an omission and a fused association meet
            // in one document, without proving they share a span: a conservative FULL.
            | "oracle_fork_fused_beside_lost_target" => (0, 1),
            "oracle_fork_context" => (0, 0),
            _ => panic!("missing branch expectation for {change_b}"),
        };
        assert_eq!(work["witnessedRejoins"], witnessed, "{change_b}: {work}");
        assert_eq!(work["fullFallbacks"], fallbacks, "{change_b}: {work}");
        let reasons = work["fallbackReasons"].as_array().unwrap();
        assert_eq!(reasons.is_empty(), fallbacks == 0, "{change_b}: {work}");
        if synthetic {
            assert_eq!(reasons, &[json!("synthetic_producer")], "{work}");
            // The unchanged caller keeps complete selected synthetic coverage; the edited B
            // document fails on its own bytes.
            let state_of = |path: &str| {
                snapshot
                    .coverage
                    .iter()
                    .find(|row| row.producer_id == producer_name && row.document_path == path)
                    .map(|row| (row.selected, row.state))
            };
            assert_eq!(
                state_of("src/A.js"),
                Some((true, trellis::semantic_evidence::CoverageState::Complete))
            );
            assert_eq!(
                state_of("src/B.js"),
                Some((true, trellis::semantic_evidence::CoverageState::Failed))
            );
        }
        if change_b == "oracle_fork_fused_target_lost" {
            assert_eq!(reasons, &[json!("fused_reference_target_lost")], "{work}");
        }
        if matches!(
            change_b,
            "oracle_fork_not_requested" | "oracle_fork_failed_exclusion"
        ) {
            let state_of = |path: &str| {
                snapshot
                    .coverage
                    .iter()
                    .find(|row| row.document_path == path)
                    .map(|row| row.state)
                    .unwrap()
            };
            assert_eq!(
                state_of("src/A.js"),
                trellis::semantic_evidence::CoverageState::Complete
            );
            assert_eq!(
                state_of("src/B.js"),
                if change_b == "oracle_fork_not_requested" {
                    trellis::semantic_evidence::CoverageState::NotRequested
                } else {
                    trellis::semantic_evidence::CoverageState::Failed
                }
            );
            assert!(
                snapshot
                    .provenance
                    .iter()
                    .all(|proof| proof.document.path != "src/B.js"),
                "an excluded document holds no facts: {snapshot:?}"
            );
        }
        if change_b == "oracle_fork_touched_b" {
            assert!(
                snapshot
                    .provenance
                    .iter()
                    .any(|proof| proof.document.path == "src/B.js" && proof.derived_from.is_some()),
                "a touched document keeps its raw-linked proofs: {snapshot:?}"
            );
        }
        if change_b == "oracle_fork_restored_b" {
            assert!(
                snapshot
                    .coverage
                    .iter()
                    .any(|row| row.document_path == "src/B.js"
                        && row.selected
                        && row.state == trellis::semantic_evidence::CoverageState::Complete),
                "restored B must regain selected complete evidence: {snapshot:?}"
            );
            assert!(
                snapshot
                    .provenance
                    .iter()
                    .any(|proof| proof.document.path == "src/B.js" && proof.derived_from.is_some()),
                "restored B must regain raw-linked proofs: {snapshot:?}"
            );
        }
        if witnessed > 0 {
            assert_eq!(work["destinationIndexBuilds"], 1, "{change_b}: {work}");
            // Only a changed document is measured: a restored or touched one reuses its version.
            assert!(
                work["destinationDocumentRows"].as_u64().unwrap() <= 2,
                "{change_b}: {work}"
            );
            assert_eq!(
                work["destinationJoinsOnReusedDocuments"], 0,
                "{change_b}: {work}"
            );
            assert_eq!(work["destinationRoleParses"], 0, "{change_b}: {work}");
            assert_eq!(work["originalRoleParses"], 0, "{change_b}: {work}");
            assert_eq!(work["originalRawDecodes"], 0, "{change_b}: {work}");
        } else {
            // FULL builds its own destination index over every destination document; a
            // fallback after an attempted witness also paid for the changed-only index.
            assert!(
                (1..=2).contains(&work["destinationIndexBuilds"].as_u64().unwrap()),
                "{change_b}: {work}"
            );
            assert!(
                work["destinationDocumentRows"].as_u64().unwrap() >= 1,
                "{change_b}: {work}"
            );
        }
    }
    if change_b == "oracle_fork_context" {
        let work: Value = work_counts(&home, next);
        eprintln!("context invalidation publication work: {work}");
        // FULL may build separate inventory and filtered views; LOCAL's one-index rule
        // does not apply, but the work must stay bounded by document passes.
        assert!(
            (1..=2).contains(&work["destinationIndexBuilds"].as_u64().unwrap()),
            "{work}"
        );
        assert_eq!(
            work["destinationDocumentRows"], 2,
            "native FULL must index both documents: {work}"
        );
        assert!(
            (2..=6).contains(&work["destinationRoleParses"].as_u64().unwrap()),
            "native FULL must rejoin both source claims in bounded passes: {work}"
        );
        let mut parses = std::collections::BTreeMap::<&str, usize>::new();
        for doc in work["parsedRoleSiteDocuments"].as_array().unwrap() {
            *parses.entry(doc["path"].as_str().unwrap()).or_default() += 1;
        }
        assert_eq!(parses.len(), 2, "{work}");
        for path in ["src/A.js", "src/B.js"] {
            assert!(
                (1..=3).contains(&parses.get(path).copied().unwrap_or_default()),
                "native FULL must parse each source in bounded document passes: {work}"
            );
        }
        assert_eq!(
            work["fullFallbacks"], 0,
            "native FULL does not enter the LOCAL fallback: {work}"
        );
    }
    if change_b == "oracle_fork_successive_local" {
        let work: Value = work_counts(&home, next);
        assert_eq!(
            work["fullFallbacks"], 0,
            "second LOCAL must witness the earliest original association: {work}"
        );
        assert_eq!(work["destinationIndexBuilds"], 1, "{work}");
        assert_eq!(work["destinationDocumentRows"], 1, "{work}");
        assert_eq!(work["destinationRoleParses"], 0, "{work}");
        assert_eq!(work["originalRawDecodes"], 0, "{work}");
        assert!(
            work["parsedRoleSiteDocuments"]
                .as_array()
                .unwrap()
                .iter()
                .all(|doc| doc["path"] == "src/B.js"),
            "{work}"
        );
        assert!(
            work["parsedTypeDocuments"]
                .as_array()
                .unwrap()
                .iter()
                .all(|doc| doc["path"] == "src/B.js"),
            "{work}"
        );
        assert!(
            work["originalNativeDocuments"]
                .as_array()
                .unwrap()
                .iter()
                .all(|doc| doc["path"] == "src/B.js"),
            "{work}"
        );
        assert!(
            work["originalSourceDocuments"]
                .as_array()
                .unwrap()
                .iter()
                .all(|doc| doc["path"] == "src/B.js"),
            "{work}"
        );
        assert!(work["currentTargetRows"].as_u64().unwrap() >= 1, "{work}");
        assert!(
            work["originalSourceHashDocuments"]
                .as_array()
                .unwrap()
                .iter()
                .all(|doc| doc["path"] == "src/B.js"),
            "{work}"
        );
        assert_eq!(
            work["indexPin"],
            serde_json::to_value(next).unwrap(),
            "{work}"
        );
        let (current_native, _) = store.retained_native_snapshot_at(next).unwrap();
        assert_eq!(
            work["destinationRevision"], current_native.revision.id,
            "{work}"
        );
        assert!(
            snapshot
                .call_bindings
                .iter()
                .any(|call| matches!(&call.declared_target,
            Some(trellis::semantic_evidence::Target::Internal {revision_id,..})
                if revision_id==&current_native.revision.id)),
            "second LOCAL must decide the latest target revision: {snapshot:?}"
        );
    }
    if change_b == "oracle_fork_missing_raw_key" {
        let work: Value = work_counts(&home, next);
        assert_eq!(work["fullFallbacks"], 1, "{work}");
        // Bounded FULL authenticates the binary and probes stored proofs without loading
        // the complete original proof inventory into Rust memory.
        assert!(work["originalRawDecodes"].as_u64().unwrap() > 0, "{work}");
        assert_eq!(
            work["indexPin"],
            serde_json::to_value(next).unwrap(),
            "{work}"
        );
        assert!(
            snapshot
                .coverage
                .iter()
                .any(|row| row.document_path == "src/A.js"
                    && row.selected
                    && row.state == trellis::semantic_evidence::CoverageState::Complete),
            "missing-key fallback published incomplete evidence: {snapshot:?}"
        );
    }
    if change_b == "oracle_fork_healthy_two_producers" {
        let work: Value = work_counts(&home, next);
        assert_eq!(work["destinationIndexBuilds"], 1, "{work}");
        assert_eq!(work["destinationJoinsOnReusedDocuments"], 0, "{work}");
        // Only A and C contain captured source claims; B is a changed native
        // target and must be indexed, not parsed as a destination source claim.
        assert_eq!(work["destinationRoleParses"], 0, "{work}");
        assert_eq!(work["destinationDocumentRows"], 1, "{work}");
        assert_eq!(work["originalRoleParses"], 0, "{work}");
        assert!(work["originalNativeRows"].as_u64().unwrap() <= 2, "{work}");
        assert!(
            work["originalNativeDocuments"]
                .as_array()
                .unwrap()
                .iter()
                .all(|doc| doc["path"] == "src/B.js"),
            "{work}"
        );
        assert!(
            work["originalSourceBytes"].as_u64().unwrap() <= (b.len() * 2) as u64,
            "{work}"
        );
        assert!(
            work["originalSourceDocuments"]
                .as_array()
                .unwrap()
                .iter()
                .all(|doc| doc["path"] == "src/B.js"),
            "{work}"
        );
        assert_eq!(work["originalRawDecodes"], 0, "{work}");
        assert!(
            work["parsedRoleSiteDocuments"]
                .as_array()
                .unwrap()
                .iter()
                .all(|doc| doc["path"] == "src/B.js"),
            "{work}"
        );
        assert!(
            work["parsedTypeDocuments"]
                .as_array()
                .unwrap()
                .iter()
                .all(|doc| doc["path"] == "src/B.js"),
            "{work}"
        );
        assert!(
            work["originalSourceHashDocuments"]
                .as_array()
                .unwrap()
                .iter()
                .all(|doc| doc["path"] == "src/B.js"),
            "{work}"
        );
        assert!(
            work["currentTargetLookups"]
                .as_array()
                .unwrap()
                .iter()
                .any(|doc| doc["path"] == "src/B.js"),
            "{work}"
        );
        // Bounded S verifies each required internal target with one keyed lookup at the
        // captured pin and one at N, for both producers: bounded by the targets, not the corpus.
        assert!(
            work["currentTargetLookups"].as_array().unwrap().len() <= 10,
            "{work}"
        );
        assert!(work["currentTargetRows"].as_u64().unwrap() >= 1, "{work}");
        // The changed-only index's declaration rows plus the keyed target lookups.
        assert!(work["currentTargetRows"].as_u64().unwrap() <= 16, "{work}");
        let (next_native, _) = store.retained_native_snapshot_at(next).unwrap();
        assert_eq!(
            work["destinationRevision"], next_native.revision.id,
            "{work}"
        );
        assert_eq!(
            work["indexPin"],
            serde_json::to_value(next).unwrap(),
            "{work}"
        );
        assert_eq!(
            work["producerIds"],
            json!(["pyrefly", "scip-typescript"]),
            "{work}"
        );
        assert_eq!(
            work["reusedDocuments"].as_array().unwrap().len(),
            2,
            "{work}"
        );
        let changed_target = next_native
            .declarations
            .iter()
            .find(|row| row.document.path == "src/B.js" && row.name.as_deref() == Some("target"))
            .unwrap();
        assert_ne!(
            next_native
                .revision
                .documents
                .iter()
                .find(|doc| doc.key.path == "src/B.js")
                .unwrap()
                .content_hash,
            native
                .revision
                .documents
                .iter()
                .find(|doc| doc.key.path == "src/B.js")
                .unwrap()
                .content_hash,
            "the changed B target must be measured from new bytes",
        );
        assert!(
            snapshot.call_bindings.iter().any(|call| {
                matches!(
                    &call.declared_target,
                    Some(trellis::semantic_evidence::Target::Internal {
                        syntax_id,
                        revision_id,
                        ..
                    }) if syntax_id == &changed_target.syntax_id
                        && revision_id == &next_native.revision.id
                )
            }),
            "changed B declaration must resolve the unchanged A source: {snapshot:?}"
        );
    }
    if matches!(change_b, "oracle_body" | "oracle_two_producers") {
        let work: Value = work_counts(&home, next);
        eprintln!("publication work counts {change_b}: {work}");
        if change_b == "oracle_body" {
            assert_eq!(work["destinationIndexBuilds"], 1, "{work}");
            assert_eq!(work["destinationRoleParses"], 0, "{work}");
            assert_eq!(work["fullFallbacks"], 0, "{work}");
            assert_eq!(work["originalRoleParses"], 0, "{work}");
            assert_eq!(work["originalRawDecodes"], 0, "{work}");
        } else {
            assert_eq!(work["fullFallbacks"], 1, "{work}");
            // One shared changed-only index for the witnessed producer; the corrupt producer's
            // FULL fails authentication before it indexes or parses anything.
            assert_eq!(work["destinationIndexBuilds"], 1, "{work}");
            assert_eq!(work["witnessedRejoins"], 1, "{work}");
            assert_eq!(
                work["fallbackReasons"],
                json!(["witness_capture_mismatch"]),
                "{work}"
            );
        }
        assert_eq!(work["destinationJoinsOnReusedDocuments"], 0, "{work}");
    }
    assert!(
        snapshot
            .coverage
            .iter()
            .any(|row| row.producer_id == producer_name && row.selected && row.requested),
        "{snapshot:?}"
    );
    if change_b.starts_with("partial_") {
        let a = snapshot
            .coverage
            .iter()
            .find(|row| row.document_path == "src/A.js")
            .unwrap();
        let b = snapshot
            .coverage
            .iter()
            .find(|row| row.document_path == "src/B.js")
            .unwrap();
        assert_eq!(a.state, trellis::semantic_evidence::CoverageState::Complete);
        assert_eq!(
            b.state,
            if matches!(change_b, "partial_unsupported" | "partial_failed") {
                trellis::semantic_evidence::CoverageState::Failed
            } else {
                trellis::semantic_evidence::CoverageState::NotRequested
            },
            "{change_b}: {b:?}"
        );
        assert!(
            snapshot
                .provenance
                .iter()
                .all(|proof| proof.document.path != "src/B.js")
        );
        if change_b == "partial_empty_covered" {
            assert!(snapshot.provenance.is_empty());
        }
    }
    if matches!(
        change_b,
        "corrupt_capture" | "two_producers" | "oracle_two_producers" | "oracle_fork_two_producers"
    ) {
        if add_unrequested_document {
            let added = snapshot
                .coverage
                .iter()
                .find(|row| row.producer_id == "scip-typescript" && row.document_path == "src/C.js")
                .expect("new document must have coverage for the selected producer");
            assert_eq!(
                (added.requested, added.selected, added.state),
                (
                    false,
                    false,
                    trellis::semantic_evidence::CoverageState::NotRequested
                ),
                "new document was never requested by the corrupt capture: {added:?}"
            );
            for path in ["src/A.js", "src/B.js"] {
                let requested = snapshot
                    .coverage
                    .iter()
                    .find(|row| row.producer_id == "scip-typescript" && row.document_path == path)
                    .unwrap();
                assert_eq!(
                    (requested.requested, requested.selected, requested.state),
                    (
                        true,
                        true,
                        trellis::semantic_evidence::CoverageState::Failed
                    ),
                    "requested document must retain failed selected coverage: {requested:?}"
                );
            }
        }
        let failed: Vec<_> = snapshot
            .coverage
            .iter()
            .filter(|row| row.producer_id == "scip-typescript" && row.requested)
            .collect();
        assert!(!failed.is_empty());
        assert!(failed.iter().all(|row| row.state
            == trellis::semantic_evidence::CoverageState::Failed
            && row.diagnostic.is_some()));
        assert!(
            snapshot
                .provenance
                .iter()
                .all(|proof| proof.producer_id != "scip-typescript")
        );
        if matches!(
            change_b,
            "two_producers" | "oracle_two_producers" | "oracle_fork_two_producers"
        ) {
            let good: Vec<_> = snapshot
                .coverage
                .iter()
                .filter(|row| row.producer_id == "pyrefly" && row.requested)
                .collect();
            assert!(!good.is_empty());
            assert!(good.iter().all(|row| {
                row.selected && row.state == trellis::semantic_evidence::CoverageState::Complete
            }));
            assert!(
                snapshot
                    .provenance
                    .iter()
                    .any(|proof| proof.producer_id == "pyrefly" && proof.derived_from.is_some())
            );
        } else {
            assert!(snapshot.provenance.is_empty());
        }
    } else if !matches!(
        change_b,
        "zero_claims"
            | "changed_a"
            | "partial_empty_covered"
            | "oracle_changed_a"
            | "oracle_fork_changed_a"
            | "oracle_fork_deleted_a"
            | "oracle_fork_deleted_b"
            | "oracle_fork_moved_a"
            | "oracle_fork_moved_b"
            | "oracle_fork_ambiguous_b"
            | "oracle_deleted_a"
            | "oracle_deleted_b"
            | "oracle_moved_a"
            | "oracle_moved_b"
            | "oracle_ambiguous_b"
    ) {
        assert!(
            !snapshot.provenance.is_empty(),
            "native rejoin should preserve valid A evidence: {snapshot:?}"
        );
    }
    if let Some(fork) = &fork_home {
        let pid: i32 = fs::read_to_string(home.join("daemon.pid"))
            .unwrap()
            .parse()
            .unwrap();
        assert!(
            trellis::testing::signal_daemon_marker(&home.join("daemon.pid"), libc::SIGTERM)
                .unwrap()
        );
        trellis::testing::wait_until("local branch daemon exit", || {
            !trellis::testing::process_running(pid)
        });
        let fork_reply = run(fork, &index_args);
        let roots = TopologyRoots::isolated_for_tests(
            if cfg!(target_os = "macos") {
                fork.join("Library/Caches/dev.squashmerge.trellis")
            } else {
                fork.join(".cache/trellis")
            },
            if cfg!(target_os = "macos") {
                fork.join("Library/Application Support/dev.squashmerge.trellis")
            } else {
                fork.join(".local/share/trellis")
            },
        );
        let oracle = trellis::testing::retry_admission(|| {
            let identity =
                trellis::store::topology::WorkspaceIdentity::discover(Some(&root), &root)?;
            trellis::store::Store::open(roots.clone(), identity)
        });
        let full = caught_up(&oracle, &fork_reply);
        assert_eq!(
            full, next,
            "forked FULL and LOCAL pins must share the same seeded identity"
        );
        assert_eq!(
            serde_json::to_vec(&snapshot).unwrap(),
            serde_json::to_vec(&oracle.semantic_at(full).unwrap()).unwrap(),
            "forked selected FULL/LOCAL semantic output differs",
        );
        assert_eq!(
            store
                .semantic_batch_report_at(next, &digests[producer_name])
                .unwrap(),
            oracle
                .semantic_batch_report_at(full, &digests[producer_name])
                .unwrap(),
            "forked selected FULL/LOCAL report differs",
        );
        if change_b == "oracle_fork_healthy_two_producers" {
            for producer in ["scip-typescript", "pyrefly"] {
                assert!(
                    snapshot.coverage.iter().any(|row| {
                        row.producer_id == producer
                            && row.selected
                            && row.requested
                            && row.state == trellis::semantic_evidence::CoverageState::Complete
                    }),
                    "missing healthy selected coverage for {producer}: {snapshot:?}"
                );
                assert!(
                    snapshot.provenance.iter().any(|proof| {
                        proof.producer_id == producer && proof.derived_from.is_some()
                    }),
                    "missing selected proof for {producer}: {snapshot:?}"
                );
                assert_eq!(
                    store
                        .semantic_batch_report_at(next, &digests[producer])
                        .unwrap(),
                    oracle
                        .semantic_batch_report_at(full, &digests[producer])
                        .unwrap(),
                    "forked selected FULL/LOCAL report differs for {producer}",
                );
            }
        }
    }
    assert_eq!(
        store.selected_raw_inputs_at(next).unwrap().len(),
        if matches!(
            change_b,
            "two_producers"
                | "oracle_two_producers"
                | "oracle_fork_two_producers"
                | "oracle_fork_staggered_producers"
                | "oracle_fork_healthy_two_producers"
        ) {
            2
        } else {
            1
        }
    );
    if matches!(
        change_b,
        "duplicate_call_claims"
            | "contradictory_calls"
            | "oracle_duplicate_call_claims"
            | "oracle_contradictory_calls"
            | "oracle_fork_duplicate_call_claims"
            | "oracle_fork_contradictory_calls"
    ) {
        let calls: Vec<_> = snapshot
            .call_bindings
            .iter()
            .filter(|call| call.join.anchor.document.path == "src/A.js")
            .collect();
        assert_eq!(calls.len(), 2, "{snapshot:?}");
        let distinct: std::collections::BTreeSet<_> = calls
            .iter()
            .map(|call| {
                let proof = snapshot
                    .provenance
                    .iter()
                    .find(|proof| proof.id == call.provenance_id)
                    .unwrap();
                proof.derived_from.as_ref().unwrap().provenance_id.as_str()
            })
            .collect();
        assert_eq!(distinct.len(), 2);
        assert_eq!(calls[0].join.anchor, calls[1].join.anchor);
        if matches!(
            change_b,
            "contradictory_calls"
                | "oracle_contradictory_calls"
                | "oracle_fork_contradictory_calls"
        ) {
            assert!(calls.iter().all(|call| call.resolution
                == trellis::semantic_evidence::Resolution::Ambiguous
                && call.candidates.len() == 2));
        }
    }
    if matches!(
        change_b,
        "unmatched_both" | "oracle_unmatched_both" | "oracle_fork_unmatched_both"
    ) {
        // The envelopes are not stored: re-derive them from the retained binary (#1248 PR 3).
        let claims = store.selected_raw_claims_at(prior).unwrap();
        let unmatched: Vec<_> = claims[0]
            .iter()
            .filter(|claim| claim.envelope.raw["symbol"] == "unmatched0#")
            .map(|claim| claim.captured_proof_id.as_str())
            .collect();
        assert_eq!(unmatched.len(), 1);
        assert!(snapshot.provenance.iter().all(|proof| {
            proof
                .derived_from
                .as_ref()
                .is_none_or(|raw| raw.provenance_id != unmatched[0])
        }));
        assert!(
            snapshot
                .coverage
                .iter()
                .filter(|row| row.document_path == "src/A.js")
                .all(|row| row.state == trellis::semantic_evidence::CoverageState::Complete),
            "{snapshot:?}"
        );
        assert!(
            snapshot
                .provenance
                .iter()
                .any(|proof| proof.document.path == "src/A.js" && proof.derived_from.is_some())
        );
    }
    if change_b == "caller_failed" {
        let caller = snapshot
            .coverage
            .iter()
            .find(|row| row.document_path == "src/A.js")
            .unwrap();
        let target = snapshot
            .coverage
            .iter()
            .find(|row| row.document_path == "src/B.js")
            .unwrap();
        assert_eq!(
            caller.state,
            trellis::semantic_evidence::CoverageState::Failed
        );
        assert_eq!(
            target.state,
            trellis::semantic_evidence::CoverageState::Complete
        );
        assert!(
            snapshot
                .provenance
                .iter()
                .all(|proof| proof.document.path != "src/A.js")
        );
        assert!(
            snapshot
                .provenance
                .iter()
                .any(|proof| proof.document.path == "src/B.js" && proof.derived_from.is_some())
        );
    }
    if change_b == "changed_a" {
        assert!(
            prior_semantic
                .provenance
                .iter()
                .any(|proof| proof.document.path == "src/A.js")
        );
        assert!(!prior_semantic.call_bindings.is_empty());
        assert_eq!(store.semantic_at(prior).unwrap(), prior_semantic);
        assert!(
            snapshot
                .provenance
                .iter()
                .all(|proof| proof.document.path != "src/A.js")
        );
        assert!(
            snapshot
                .call_bindings
                .iter()
                .all(|binding| binding.join.anchor.document.path != "src/A.js")
        );
        assert!(
            snapshot
                .provenance
                .iter()
                .any(|proof| proof.document.path == "src/B.js" && proof.derived_from.is_some())
        );
    }
    if change_b == "missing_b" {
        let a = snapshot
            .coverage
            .iter()
            .find(|row| row.document_path == "src/A.js")
            .unwrap();
        assert_eq!(
            a.state,
            trellis::semantic_evidence::CoverageState::Partial,
            "{snapshot:?}"
        );
        assert!(a.selected && a.requested);
        assert!(a.diagnostic.is_some());
        assert!(
            a.observed_roles
                .contains(&trellis::semantic_evidence::Role::Definition)
        );
        assert!(
            snapshot
                .provenance
                .iter()
                .any(|proof| proof.document.path == "src/A.js" && proof.derived_from.is_some())
        );
        assert!(
            snapshot
                .call_bindings
                .iter()
                .all(|binding| binding.join.anchor.document.path != "src/A.js")
        );
        assert!(
            snapshot
                .provenance
                .iter()
                .all(|proof| proof.document.path != "src/B.js")
        );
    }
    if change_b == "regular" {
        let (r2_native, _) = store.retained_native_snapshot_at(next).unwrap();
        let captured_target = native
            .declarations
            .iter()
            .find(|declaration| {
                declaration.document.path == "src/B.js"
                    && declaration.name.as_deref() == Some("target")
            })
            .unwrap();
        let current_target = r2_native
            .declarations
            .iter()
            .find(|declaration| {
                declaration.document.path == "src/B.js"
                    && declaration.name.as_deref() == Some("target")
            })
            .unwrap();
        assert_eq!(captured_target.syntax_id, current_target.syntax_id);
        let retargeted: Vec<_> = snapshot
            .call_bindings
            .iter()
            .filter(|binding| binding.join.anchor.document.path == "src/A.js")
            .collect();
        assert_eq!(
            retargeted.len(),
            1,
            "expected unique rejoined A call: {snapshot:?}"
        );
        let call = retargeted[0];
        assert_eq!(
            call.resolution,
            trellis::semantic_evidence::Resolution::Resolved
        );
        assert_eq!(call.stale_target, Some(false));
        match call.declared_target.as_ref().expect("verified target") {
            trellis::semantic_evidence::Target::Internal {
                syntax_id,
                revision_id,
                ..
            } => {
                assert_eq!(syntax_id, &current_target.syntax_id);
                assert_eq!(revision_id, &r2_native.revision.id);
            }
            other => panic!("expected a verified internal target, found {other:?}"),
        }
        let call_proof = snapshot
            .provenance
            .iter()
            .find(|proof| proof.id == call.provenance_id)
            .unwrap();
        let raw = call_proof
            .derived_from
            .as_ref()
            .expect("retargeted call requires one raw link");
        let inputs = store.selected_raw_inputs_at(next).unwrap();
        let captured_raw = inputs[0]
            .proofs
            .iter()
            .find(|(id, _)| id == &raw.provenance_id)
            .unwrap();
        assert_eq!(captured_raw.1.fact_digest, raw.fact_digest);
        assert_eq!(captured_raw.1.record_kind, "occurrence");
        let captured_proofs: std::collections::BTreeSet<_> = prior_semantic
            .provenance
            .iter()
            .filter_map(|proof| {
                proof
                    .derived_from
                    .as_ref()
                    .map(|raw| raw.provenance_id.as_str())
            })
            .collect();
        let derived: Vec<_> = snapshot
            .provenance
            .iter()
            .filter_map(|proof| proof.derived_from.as_ref().map(|raw| (proof, raw)))
            .collect();
        assert!(!derived.is_empty());
        for (proof, raw) in derived {
            assert!(captured_proofs.contains(raw.provenance_id.as_str()));
            assert_eq!(
                proof.revision_id,
                store
                    .retained_native_snapshot_at(next)
                    .unwrap()
                    .0
                    .revision
                    .id
            );
            assert_eq!(
                proof.freshness,
                trellis::semantic_evidence::Freshness::PossiblyStale
            );
        }
        assert!(
            snapshot
                .call_bindings
                .iter()
                .all(|binding| binding.stale_target != Some(true))
        );
    }
    if !matches!(
        change_b,
        "zero_claims" | "corrupt_capture" | "two_producers" | "changed_a" | "partial_empty_covered"
    ) {
        assert!(
            snapshot
                .provenance
                .iter()
                .any(|proof| proof.derived_from.is_some()),
            "{snapshot:?}"
        );
    }
    if change_b == "regular" {
        use trellis::graph_query::{
            BoundaryReason, DEFAULT_DEPTH, DEFAULT_MAX_CALLS, DEFAULT_MAX_NODES, GraphQuery, Visit,
            WarningCode,
        };
        // The rejoined importer binding is attached to its edge by the engine's candidate
        // rule, and its possiblyStale freshness is the published one, not recomputed.
        let (r2_native, _) = store.retained_native_snapshot_at(next).unwrap();
        let run = r2_native
            .declarations
            .iter()
            .find(|declaration| declaration.name.as_deref() == Some("run"))
            .unwrap();
        let answer = store
            .evidence_response()
            .unwrap()
            .graph_query(
                &GraphQuery {
                    root_syntax_id: run.syntax_id.clone(),
                    semantic_producer_id: Some(snapshot.producers[0].id.clone()),
                    depth: DEFAULT_DEPTH,
                    max_nodes: DEFAULT_MAX_NODES,
                    max_calls: DEFAULT_MAX_CALLS,
                    include_external: true,
                    include_tests: true,
                    app_paths: None,
                },
                None,
                &mut || Ok(()),
            )
            .unwrap();
        let result = answer.outcome.unwrap();
        assert_eq!(result.nodes.len(), 1);
        assert_eq!(result.edges.len(), 1);
        let edge = &result.edges[0];
        assert_eq!(edge.call.spelling.as_deref(), Some("target"));
        assert_eq!(edge.visit, Visit::Boundary);
        assert_eq!(edge.boundary_reason, BoundaryReason::Stale);
        let binding = edge.binding.as_ref().expect("rejoined binding is attached");
        assert_eq!(binding.call_id.as_deref(), Some(edge.call.id.as_str()));
        assert_eq!(binding.stale_target, Some(false));
        let proof = result
            .provenance
            .iter()
            .find(|proof| proof.id == binding.provenance_id)
            .unwrap();
        assert_eq!(
            proof.freshness,
            trellis::semantic_evidence::Freshness::PossiblyStale
        );
        assert!(proof.derived_from.is_some());
        assert!(
            result
                .warnings
                .iter()
                .any(|w| w.code == WarningCode::StaleEvidence && w.provenance_id.is_none())
        );
        assert!(
            result
                .warnings
                .iter()
                .all(|w| w.code != WarningCode::StaleTarget)
        );
    }
}

#[test]
fn native_publication_rejoins_accepted_capture_and_unchanged_is_noop() {
    selected_case("regular");
}

#[test]
fn cancellation_before_native_commit_rolls_back_native_pin() {
    // Native N no longer stages semantic work; S cancellation is owned by the worker tests.
    selected_case("cancel_after");
}

#[test]
fn selected_capture_survives_zero_claims_and_new_document() {
    selected_case("zero_claims");
    selected_case("new_document");
}

#[test]
fn full_native_publication_rejoins_accepted_capture() {
    selected_case("full");
}

#[test]
fn corrupt_index_rebaseline_discards_prior_selected_capture() {
    selected_case("corrupt_rebaseline");
}

#[test]
fn bad_shared_native_candidate_rolls_back_without_producer_failure() {
    selected_case("bad_candidate");
}

#[test]
fn retained_native_header_corruption_is_not_a_failed_producer() {
    selected_case("retained_native_header_corruption");
}

#[test]
fn structural_selection_corruption_rolls_back_without_failed_producer_rows() {
    selected_case("structural_corruption");
}

#[test]
fn native_publication_isolates_corrupt_selected_artifact() {
    selected_case("corrupt_capture");
}

#[test]
fn corrupt_selected_capture_does_not_request_new_documents() {
    selected_case("corrupt_capture_new_document");
    selected_case("two_producers_new_document");
}

#[test]
fn unmatched_at_both_native_revisions_skips_claim() {
    selected_case("unmatched_both");
}

#[test]
fn duplicate_call_claims_and_contradictory_targets_rejoin_on_native_route() {
    selected_case("duplicate_call_claims");
    selected_case("contradictory_calls");
}

#[test]
fn private_stage_excludes_prior_selected_capture() {
    selected_case("selected_private_stage");
}

#[test]
fn compatible_recovery_baseline_rejoins_selected_capture() {
    selected_case("compatible_direct");
}

#[test]
fn failed_caller_capture_keeps_independent_target_on_native_route() {
    selected_case("caller_failed");
}

#[test]
fn partial_capture_exclusions_survive_rejoin() {
    for scenario in [
        "partial_not_requested",
        "partial_unsupported",
        "partial_failed",
        "partial_empty_covered",
    ] {
        selected_case(scenario);
    }
}

#[test]
fn bad_selected_artifact_does_not_block_other_selected_producer() {
    selected_case("two_producers");
}

#[test]
fn changed_caller_and_missing_target_are_rejoined_from_captured_r1() {
    selected_case("changed_a");
    selected_case("missing_b");
}

#[test]
fn forked_seeded_local_matches_forced_full_oracle() {
    for scenario in [
        "oracle_fork_body",
        "oracle_fork_changed_a",
        "oracle_fork_missing_b",
        "oracle_fork_deleted_a",
        "oracle_fork_deleted_b",
        "oracle_fork_moved_a",
        "oracle_fork_moved_b",
        "oracle_fork_ambiguous_b",
        "oracle_fork_retained_target",
        "oracle_fork_unmatched_both",
        "oracle_fork_duplicate_call_claims",
        "oracle_fork_contradictory_calls",
        "oracle_fork_partial_unsupported",
        "oracle_fork_two_producers",
        "oracle_fork_failed_exclusion",
        "oracle_fork_fused_target_lost",
        "oracle_fork_fused_beside_lost_target",
    ] {
        eprintln!("forked oracle scenario: {scenario}");
        selected_case(scenario);
    }
}

#[test]
fn native_publication_keeps_prior_semantics_immutable_until_catchup() {
    selected_case("native_before_catchup");
}

#[test]
fn restored_captured_document_matches_forced_full_without_in_process_oracle() {
    selected_case("oracle_fork_restored_b");
}

/// #567: a document the artifact does not cover, in the artifact's own language, must not send
/// an edit elsewhere to FULL.
#[test]
fn edit_beside_a_not_requested_document_takes_the_fast_path() {
    selected_case("oracle_fork_not_requested");
}

/// #567: a touched file changes the capture stat, so the head cannot stand, but no document
/// changed: a new daemon's reconciliation publishes on the fast path.
#[test]
fn stat_only_change_after_restart_takes_the_fast_path() {
    selected_case("oracle_fork_touched_b");
}

#[test]
fn synthetic_batch_native_edit_records_synthetic_producer_fallback() {
    selected_case("oracle_fork_synthetic");
}

#[test]
fn two_healthy_producers_share_one_incremental_destination() {
    selected_case("oracle_fork_healthy_two_producers");
}

/// #567: batches of two languages, imported at different revisions, each reuse only what they
/// captured: a document stale for one must not fail the other's witness.
#[test]
fn producers_imported_at_different_revisions_each_take_the_fast_path() {
    selected_case("oracle_fork_staggered_producers");
}

#[test]
fn successive_local_publications_reuse_original_capture_without_unchanged_work() {
    selected_case("oracle_fork_successive_local");
}

/// #555: past the old 64 MiB cap the CLI import selects the artifact, retains it, and a later
/// publication still takes the witnessed fast path instead of silently falling back.
#[test]
fn artifact_over_the_old_cap_imports_and_rejoins_on_the_fast_path() {
    selected_case("oracle_fork_over_old_cap");
}

#[test]
fn missing_admitted_document_key_uses_same_transaction_full_fallback() {
    selected_case("oracle_fork_missing_raw_key");
}

#[test]
fn raw_replacement_uses_new_captured_associations() {
    selected_case("oracle_fork_raw_replacement");
}

#[test]
fn context_invalidation_uses_full_oracle() {
    selected_case("oracle_fork_context");
}

#[test]
fn incremental_local_matches_independent_full_oracle() {
    for scenario in [
        "oracle_body",
        "oracle_changed_a",
        "oracle_missing_b",
        "oracle_retained_target",
        "oracle_restored_b",
        "oracle_deleted_a",
        "oracle_deleted_b",
        "oracle_moved_a",
        "oracle_moved_b",
        "oracle_ambiguous_b",
        "oracle_unmatched_both",
        "oracle_duplicate_call_claims",
        "oracle_contradictory_calls",
        "oracle_partial_unsupported",
        "oracle_two_producers",
    ] {
        selected_case(scenario);
    }
}

#[test]
fn runner_body_edit_reuses_captured_anchor_across_unrelated_ignore_inventory() {
    let temp = Builder::new()
        .prefix("semantic-runner-body-")
        .tempdir_in("/tmp")
        .unwrap();
    let scratch = fs::canonicalize(temp.path()).unwrap();
    let script = r#"
import importlib.util, json, shutil, sqlite3, sys, time
from pathlib import Path
from contextlib import closing
repo, scratch, binary = Path(sys.argv[1]), Path(sys.argv[2]), Path(sys.argv[3])
spec = importlib.util.spec_from_file_location('runner', repo / 'tools/verify-67-mixed-performance.py')
m = importlib.util.module_from_spec(spec)
spec.loader.exec_module(m)
m.EVIDENCE = scratch / 'evidence'
m.EVIDENCE.mkdir()
m.BINARY = binary
m.DEADLINE = time.monotonic() + 300
# Keep the runner's document topology, not its performance-sized method bodies.
corpus = scratch / 'tiny-corpus'
for language, suffix in [('java','java'), ('javascript','js'), ('python','py')]:
    for ordinal in range(250):
        name = f'Cmedium{ordinal:04d}'
        if language == 'java':
            source = f'public class {name} {{ public static int f0(){{return 40000;}} public static int f1(int n){{if(n>0) return f0(); return 0;}} }}\n'
        elif language == 'javascript':
            source = 'export function f0(){return 4000;}\nexport function f1(n){if(n>0) return f0(); return 0;}\n'
        else:
            source = 'def f0(): return 4000\ndef f1(n):\n    if n > 0: return f0()\n    return 0\n'
        dest = corpus / language / f'{name}.{suffix}'
        dest.parent.mkdir(parents=True, exist_ok=True)
        dest.write_text(source)
# The five module roots and 245 leaves retain exactly 250 Rust documents.
(corpus / 'rust').mkdir()
(corpus / 'rust/lib.rs').write_text(''.join(f'pub mod g{group:02d};\n' for group in range(4)))
for group in range(4):
    directory = corpus / f'rust/g{group:02d}'
    directory.mkdir()
    ordinals = range(245 * group // 4, 245 * (group + 1) // 4)
    (directory / 'mod.rs').write_text(''.join(f'pub mod Cmedium{ordinal:04d};\n' for ordinal in ordinals))
    for ordinal in ordinals:
        (directory / f'Cmedium{ordinal:04d}.rs').write_text('pub fn f0()->i32{600}\npub fn f1(n:i32)->i32{if n>0 {return f0();} 0}\n')
assert len(list(corpus.rglob('*.*'))) == 1000

def seed_small(workspace, daemon, edited=None):
    anchor = Path('javascript/Cmedium0010.js')
    sentinels = [anchor, Path('java/Cmedium0010.java'),
                 Path('python/Cmedium0010.py'), Path('rust/g00/Cmedium0010.rs')]
    workspace.mkdir()
    for relative in sentinels:
        dest = workspace / relative
        dest.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(corpus / relative, dest)
    anchor_hash = m.sha_file(workspace / anchor)
    def publish():
        m.command([str(binary), 'index', '--workspace', str(workspace)], env=m.env_for(daemon.home))
        return m.wait_caught_up(daemon.home)
    r1 = publish()
    with closing(sqlite3.connect(f'file:{m.db_for(daemon.home)}?mode=ro', uri=True)) as db:
        assert db.execute('SELECT count(*) FROM revision_documents WHERE revision_id=?', (r1,)).fetchone()[0] == 4
    artifact, imported = m.import_fixture(binary, workspace, daemon, 'medium', r1)
    shutil.copytree(corpus, workspace, dirs_exist_ok=True)
    if edited is not None:
        for relative, source in edited.items():
            shutil.copyfile(source, workspace / relative)
    r2 = publish()
    assert r2 not in (r1, imported)
    assert m.sha_file(workspace / anchor) == anchor_hash
    with closing(sqlite3.connect(f'file:{m.db_for(daemon.home)}?mode=ro', uri=True)) as db:
        assert db.execute('SELECT count(*) FROM revision_documents WHERE revision_id=?', (r2,)).fetchone()[0] == 1000
        m.selected_proof(db, r2, anchor.as_posix(), artifact)
    return r2, artifact, anchor, anchor_hash
workspace, home = scratch / 'medium-workspace', scratch / 'home'
home.mkdir()
daemon = m.Daemon(binary, home, 'warm')
try:
    daemon.start()
    prior, artifact, anchor, anchor_hash = seed_small(workspace, daemon)
    with closing(sqlite3.connect(f'file:{m.db_for(home)}?mode=ro', uri=True)) as db:
        capture = db.execute('SELECT captured_pin FROM semantic_revision_raw_selections WHERE revision_id=?', (prior,)).fetchone()[0]
        r1 = db.execute('SELECT retained_config,config_hash FROM native_revisions WHERE id=?', (capture,)).fetchone()
        r2 = db.execute('SELECT retained_config,config_hash FROM native_revisions WHERE id=?', (prior,)).fetchone()
        original = json.loads(r1[0]); current = json.loads(r2[0])
        extra = [entry for entry in current if entry not in original]
        # The new rust/g0N directories have no ignore files; absent ones are not config
        # inputs (#1327), so the config and its hash are unchanged.
        assert extra == [], extra
        assert r1[1] == r2[1]
        links = db.execute('SELECT m.revision_id,d.id,d.extraction_context,d.content_hash FROM revision_documents m JOIN document_versions d ON d.vid=m.vid WHERE m.revision_id IN (?,?) AND m.path=? ORDER BY m.revision_id', (capture,prior,anchor.as_posix())).fetchall()
        assert len(links)==2 and len({link[1:] for link in links}) == 1, links
    language, relative, kind = m.planned_edit('medium', 'body', 0)
    assert (language,relative.as_posix(),kind)==('java','java/Cmedium0000.java','grow')
    before = m.request_rows(home)
    generation, number = prior.rsplit(':', 1)
    wall = time.time_ns() / 1_000_000
    old, new = m.edit_leaf(workspace / relative, language, kind)
    assert (old,new)==('40000','140000'), (old,new)
    _, output, _, _, ended_wall = m.command([str(binary), 'index', '--workspace', str(workspace)], env=m.env_for(home), timed=True)
    pin = json.loads(output)['publishedRevision']
    revision = f"pin:v1:{pin['indexGeneration']}:{pin['indexRevision']}"
    assert revision == f'{generation}:{int(number)+1}'
    after = m.request_rows(home)
    added = set(after) - set(before)
    assert len(added) == 1, added
    request = added.pop()
    state, request_generation, request_revision, incarnation, error = after[request]
    assert (state, request_generation, request_revision, error) == ('done', pin['indexGeneration'], pin['indexRevision'], None)
    deadline = min(m.DEADLINE - 10, time.monotonic() + 5)
    while True:
        completed = [marker for marker in m.markers(daemon.path)
                     if marker['event'] == 'index_request_complete' and marker['detail'].get('request') == request]
        if completed:
            break
        assert time.monotonic() < deadline, request
        time.sleep(.01)
    assert len(completed) == 1 and completed[0]['incarnation'] == incarnation, completed
    complete = completed[0]['detail']
    assert (complete['generation'], int(complete['revision'])) == (request_generation, request_revision)
    observed = m.sample_publication(daemon.path, generation=request_generation, revision=request_revision,
        incarnation=incarnation, request=request, request_mode=complete['mode'], start_wall_ms=wall, cli_end_wall_ms=ended_wall)
    assert observed['publication_mode']=='local', observed
    with closing(sqlite3.connect(f'file:{m.db_for(home)}?mode=ro', uri=True)) as db:
        m.check_changed_source(db, revision,relative.as_posix(),(workspace / relative).read_bytes())
    revision = m.wait_caught_up(home)
    assert revision == f'{generation}:{int(number)+2}', revision
    with closing(sqlite3.connect(f'file:{m.db_for(home)}?mode=ro', uri=True)) as db:
        m.selected_proof(db, revision, anchor.as_posix(), artifact)
        m.check_changed_source(db, revision,relative.as_posix(),(workspace / relative).read_bytes())
    assert m.sha_file(workspace / anchor)==anchor_hash
    work = json.loads((scratch / 'work-counts.json').read_text())
    assert work['witnessedRejoins']==1 and work['fullFallbacks']==0, work
    assert work['originalNativeRows']==0 and work['originalSourceBytes']==0, work
    assert work['destinationDocumentRows']==996, work
    # Only the anchor is a scip-typescript document: the other sentinels are other languages.
    assert len(work['reusedDocuments'])==1 and work['destinationRoleParses']==0, work
    with closing(sqlite3.connect(f'file:{m.db_for(home)}?mode=ro', uri=True)) as db:
        local_digest = m.parity_digest(db, revision, workspace)
        local_reports = db.execute('SELECT DISTINCT report_json FROM semantic_import_reports ORDER BY report_json').fetchall()
finally:
    daemon.stop()

oracle_home, oracle_root = scratch / 'oracle-home', scratch / 'oracle-workspace'
oracle_home.mkdir()
oracle = m.Daemon(binary, oracle_home, 'oracle')
try:
    oracle.start()
    oracle_pin, oracle_artifact, oracle_anchor, oracle_hash = seed_small(
        oracle_root, oracle, edited={relative.as_posix(): workspace / relative})
    assert oracle_hash == anchor_hash and oracle_anchor == anchor
    with closing(sqlite3.connect(f'file:{m.db_for(oracle_home)}?mode=ro', uri=True)) as db:
        m.selected_proof(db, oracle_pin, oracle_anchor.as_posix(), oracle_artifact)
        oracle_digest = m.parity_digest(db, oracle_pin, oracle_root)
        oracle_reports = db.execute('SELECT DISTINCT report_json FROM semantic_import_reports ORDER BY report_json').fetchall()
    assert local_digest == oracle_digest, [name for name in local_digest if local_digest[name] != oracle_digest[name]]
    assert local_digest['semantic_import_reports'] == oracle_digest['semantic_import_reports']
    assert len(local_reports) == len(oracle_reports) == 1, (local_reports, oracle_reports)
finally:
    oracle.stop()
"#;
    let output = Command::new("python3")
        .arg("-c")
        .arg(script)
        .arg(env!("CARGO_MANIFEST_DIR"))
        .arg(&scratch)
        .arg(env!("CARGO_BIN_EXE_trellis"))
        .env(
            "TRELLIS_TEST_LOCAL_WORK_COUNTS_FILE",
            scratch.join("work-counts.json"),
        )
        .env("TRELLIS_TEST_LOCAL_FULL_ORACLE", "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "runner-shaped local publication failed: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    // The runner stops each daemon with SIGTERM, which skips the daemon's own
    // socket cleanup; its teardown removes a long data root's /tmp directory (#1338).
    for home in ["home", "oracle-home"] {
        let paths =
            trellis::daemon::SocketPaths::new(&crate::support::data_dir(&scratch.join(home)));
        let private = paths.socket.parent().unwrap();
        if private != paths.run {
            assert!(
                !private.exists(),
                "the runner left {home}'s private socket directory {}",
                private.display()
            );
        }
    }
}

/// A FULL rejoin joins its stored claims grouped by document (#494). Stored claims are keyed
/// by a digest, so loading them in `proof_id` order interleaved the documents and made the
/// one-document role-site cache re-parse a source for nearly every occurrence.
#[test]
fn full_rejoin_parses_each_document_a_bounded_number_of_times() {
    use protobuf::{EnumOrUnknown, Message};
    const CALLERS: usize = 8;
    const CALLS: usize = 4;
    let temp = Builder::new()
        .prefix("semantic-rejoin-order-")
        .tempdir_in("/tmp")
        .unwrap();
    let home = temp.path().join("home");
    fs::create_dir(&home).unwrap();
    fs::write(home.join("force-full"), b"1").unwrap();
    fs::write(home.join("work-counts"), b"1").unwrap();
    let root = temp.path().join("checkout");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join(".gitignore"), ".trellis-semantic-batch*/\n").unwrap();
    let caller =
        |ordinal: usize| format!("function c{ordinal}(){{ {}}}\n", "target(); ".repeat(CALLS));
    let mut documents = vec![(
        "src/B.js".to_owned(),
        "function target(){ return 1; }\n".to_owned(),
    )];
    documents.extend((0..CALLERS).map(|ordinal| (format!("src/C{ordinal}.js"), caller(ordinal))));
    for (path, text) in &documents {
        fs::write(root.join(path), text).unwrap();
    }
    let root = fs::canonicalize(root).unwrap();
    let root_string = root.to_str().unwrap();
    run(&home, &["index", "--workspace", root_string]);
    let roots = TopologyRoots::isolated_for_tests(
        if cfg!(target_os = "macos") {
            home.join("Library/Caches/dev.squashmerge.trellis")
        } else {
            home.join(".cache/trellis")
        },
        if cfg!(target_os = "macos") {
            home.join("Library/Application Support/dev.squashmerge.trellis")
        } else {
            home.join(".local/share/trellis")
        },
    );
    let identity =
        trellis::store::topology::WorkspaceIdentity::discover(Some(&root), &root).unwrap();
    let index_db = roots.index_db(&identity);
    let mut binary = scip::types::Index::new();
    for (path, text) in &documents {
        let mut doc = scip::types::Document::new();
        doc.relative_path = path.clone();
        doc.language = "javascript".into();
        doc.position_encoding = EnumOrUnknown::from_i32(2);
        for (start, _) in text.match_indices("target") {
            let mut occurrence = scip::types::Occurrence::new();
            occurrence.range = vec![0, start as i32, (start + 6) as i32];
            occurrence.symbol = "pkg target.".into();
            occurrence.symbol_roles = i32::from(path == "src/B.js");
            doc.occurrences.push(occurrence);
        }
        if path == "src/B.js" {
            let mut info = scip::types::SymbolInformation::new();
            info.symbol = "pkg target.".into();
            info.kind = EnumOrUnknown::from_i32(26);
            info.display_name = "target".into();
            doc.symbols.push(info);
        }
        binary.documents.push(doc);
    }
    let paths: Vec<&str> = documents.iter().map(|(path, _)| path.as_str()).collect();
    let (descriptor, digest) = write_batch(
        &index_db,
        &root,
        "scip-typescript",
        &[("javascript", &paths, binary.write_to_bytes().unwrap())],
        &[],
        ".trellis-semantic-batch",
    );
    let descriptor = descriptor.display().to_string();
    run(&home, &import_args(root_string, &descriptor, &digest));
    // One changed caller makes the next native publication rejoin the selected capture.
    fs::write(root.join("src/C0.js"), caller(0) + "// edited\n").unwrap();
    let _ = fs::remove_file(home.join("work-counts.json"));
    let reply = run(&home, &["index", "--workspace", root_string]);
    // The test's own daemon may hold the index briefly: admission contention is typed
    // and retried, and nothing else is (#712).
    let store = trellis::testing::retry_admission(|| {
        trellis::store::Store::open(
            roots.clone(),
            trellis::store::topology::WorkspaceIdentity::discover(Some(&root), &root)?,
        )
    });
    let pin = caught_up(&store, &reply);
    let work = work_counts(&home, pin);
    let mut parses = std::collections::BTreeMap::<String, usize>::new();
    for doc in work["parsedRoleSiteDocuments"].as_array().unwrap() {
        *parses
            .entry(doc["path"].as_str().unwrap().to_owned())
            .or_default() += 1;
    }
    // The staged FULL join has separate captured, destination and filtered-destination
    // document passes. Each pass may parse a document once, not once per occurrence.
    assert_eq!(parses.len(), documents.len(), "unexpected parsed documents");
    for (path, _) in &documents {
        let count = parses.get(path).copied().unwrap_or_default();
        assert!(
            (1..=3).contains(&count),
            "FULL must parse {path} without re-parsing per occurrence: {parses:?}"
        );
    }
}
