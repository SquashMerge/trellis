#![cfg(feature = "test-support")]
//! Leader-owned watcher and durable FIFO share one native publication stream.
use std::{
    fs,
    sync::{Arc, atomic::AtomicBool},
    time::{Duration, Instant},
};
use trellis::{
    index_coordinator::{self, WatcherWork},
    indexer::IndexOptions,
    store::Store,
};

#[test]
fn leader_reconciles_edit_without_explicit_request() {
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let source = workspace.path().join("a.js");
    fs::write(&source, "function before() { return 1; }\n").unwrap();
    let store = Store::open_for_tests(state.path(), workspace.path()).unwrap();
    let options = IndexOptions::new(workspace.path().to_owned());
    let cancel = Arc::new(AtomicBool::new(false));
    let session =
        index_coordinator::establish_serving_session(&store, Some(&options), &cancel).unwrap();
    let before = store.status().unwrap().revision;
    let mut work = WatcherWork::new(&store, &session, &options).unwrap();
    fs::write(&source, "function after() { return 2; }\n").unwrap();
    let until = Instant::now() + trellis::testing::HANG_BACKSTOP;
    while Instant::now() < until && store.status().unwrap().revision == before {
        work.reconcile_due(&store, &session, &options, &cancel, false)
            .unwrap();
        std::thread::sleep(Duration::from_millis(30));
    }
    assert_ne!(
        store.status().unwrap().revision,
        before,
        "watch signal must publish a fresh selected revision"
    );
    let pinned = store.evidence_response().unwrap();
    let (_, historical) = pinned.source_at("a.js", Some(before)).unwrap().unwrap();
    assert_eq!(historical.text, "function before() { return 1; }\n");
    pinned.finish(()).unwrap();
}

/// #576: the watcher publishes a source that grows past the size cap, or stops being UTF-8,
/// as a skipped file, and the file recovers when it changes back.
#[test]
fn watcher_skips_an_unreadable_source_and_recovers_when_it_changes_back() {
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let source = workspace.path().join("a.js");
    let good = "function before() { return other(); }\n";
    fs::write(&source, good).unwrap();
    fs::write(workspace.path().join("b.js"), "function other() {}\n").unwrap();
    let store = Store::open_for_tests(state.path(), workspace.path()).unwrap();
    let mut options = IndexOptions::new(workspace.path().to_owned());
    options.max_file_bytes = 256;
    let cancel = Arc::new(AtomicBool::new(false));
    let session =
        index_coordinator::establish_serving_session(&store, Some(&options), &cancel).unwrap();
    let mut work = WatcherWork::new(&store, &session, &options).unwrap();
    let mut publish = |bytes: &[u8]| {
        let before = store.status().unwrap().revision;
        fs::write(&source, bytes).unwrap();
        let until = Instant::now() + trellis::testing::HANG_BACKSTOP;
        while store.status().unwrap().revision == before {
            assert!(Instant::now() < until, "the watcher did not publish");
            work.reconcile_due(&store, &session, &options, &cancel, false)
                .unwrap();
            std::thread::sleep(Duration::from_millis(30));
        }
        store.status().unwrap()
    };
    let mut latin1 = good.as_bytes().to_vec();
    latin1.extend_from_slice(b"// caf\xe9\n");
    for (bytes, diagnostic) in [
        (
            format!("{good}//{}\n", " ".repeat(300)).into_bytes(),
            "--max-file-bytes",
        ),
        (latin1, "not UTF-8"),
    ] {
        let status = publish(&bytes);
        assert_eq!(status.stats.files, 2);
        assert!(
            status
                .diagnostics
                .iter()
                .any(|d| d.path.as_deref() == Some("a.js") && d.message.contains(diagnostic)),
            "{:?}",
            status.diagnostics
        );
        // Its stored source says why it wasn't read. A reader's snapshot ends when it drops.
        let pinned = store.evidence_response().unwrap();
        let (_, file) = pinned.source_at("a.js", None).unwrap().unwrap();
        assert!(file.text.contains("Trellis did not read this file"));
        pinned.finish(()).unwrap();
        drop(pinned);
        let status = publish(good.as_bytes());
        assert!(status.diagnostics.is_empty(), "{:?}", status.diagnostics);
        let pinned = store.evidence_response().unwrap();
        assert_eq!(
            pinned.source_at("a.js", None).unwrap().unwrap().1.text,
            good
        );
        pinned.finish(()).unwrap();
    }
}

/// #1601: a symlink is never a source, whatever it points to: a file in the checkout, a
/// directory, a file outside the checkout or nothing. The first index publishes with such links
/// present, and adding or removing them later never fails a watcher reconciliation.
#[cfg(unix)]
#[test]
fn watcher_skips_source_symlinks_as_they_come_and_go() {
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let root = workspace.path().to_owned();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("src/a.ts"), "export function a() {}\n").unwrap();
    let edited = root.join("b.ts");
    fs::write(&edited, "export function b() {}\n").unwrap();
    let escaped = outside.path().join("o.ts");
    fs::write(&escaped, "export function o() {}\n").unwrap();
    let links = [
        ("file.ts", root.join("src/a.ts")),
        ("dir.ts", root.join("src")),
        ("out.ts", escaped),
        ("gone.ts", root.join("missing.ts")),
    ];
    let add = || {
        for (link, target) in &links {
            std::os::unix::fs::symlink(target, root.join(link)).unwrap();
        }
    };
    let only_regular_sources = |store: &Store| {
        let status = store.status().unwrap();
        assert_eq!(status.stats.files, 2);
        assert!(status.diagnostics.is_empty(), "{:?}", status.diagnostics);
        for (link, _) in &links {
            assert!(store.source_at(link, None).unwrap().is_none(), "{link}");
        }
        assert!(store.source_at("src/a.ts", None).unwrap().is_some());
    };
    add();
    let store =
        trellis::testing::retry_admission(|| Store::open_for_tests(state.path(), workspace.path()));
    let options = IndexOptions::new(workspace.path().to_owned());
    let cancel = Arc::new(AtomicBool::new(false));
    let session =
        index_coordinator::establish_serving_session(&store, Some(&options), &cancel).unwrap();
    only_regular_sources(&store);
    let mut work = WatcherWork::new(&store, &session, &options).unwrap();
    // Each step also edits a regular source, so the step ends with a publication whose
    // capture walked after the links changed.
    let mut publish = |text: &str| {
        let before = store.status().unwrap().revision;
        fs::write(&edited, text).unwrap();
        let until = Instant::now() + trellis::testing::HANG_BACKSTOP;
        while store.status().unwrap().revision == before {
            assert!(Instant::now() < until, "the watcher did not publish");
            work.reconcile_due(&store, &session, &options, &cancel, false)
                .unwrap();
            std::thread::sleep(Duration::from_millis(30));
        }
        assert_eq!(store.source_at("b.ts", None).unwrap().unwrap().1.text, text);
    };
    for (link, _) in &links {
        fs::remove_file(root.join(link)).unwrap();
    }
    publish("export function removed() {}\n");
    only_regular_sources(&store);
    add();
    publish("export function added() {}\n");
    only_regular_sources(&store);
}

#[test]
fn delayed_snapshot_does_not_publish_after_pre_cutoff_edit() {
    use notify::{Event, EventKind, event::ModifyKind};
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let source = workspace.path().join("a.js");
    fs::write(&source, "function original() {}\n").unwrap();
    let store = Store::open_for_tests(state.path(), workspace.path()).unwrap();
    let options = IndexOptions::new(workspace.path().to_owned());
    let cancel = Arc::new(AtomicBool::new(false));
    let owner =
        index_coordinator::establish_serving_session(&store, Some(&options), &cancel).unwrap();
    let mut work = WatcherWork::new(&store, &owner, &options).unwrap();
    // Drain the initial full wake and establish a known selected baseline.
    work.reconcile_due(&store, &owner, &options, &cancel, true)
        .unwrap();
    let prior = store.status().unwrap().revision;
    fs::write(&source, "function first() {}\n").unwrap();
    let admitted = std::cell::Cell::new(false);
    let published = work
        .reconcile_due_observed(&store, &owner, &options, &cancel, true, |capture, watch| {
            assert!(capture.files.iter().any(|file| file.path == "a.js"));
            admitted.set(true);
            fs::write(&source, "function second() {}\n").unwrap();
            watch.submit_event(Ok(Event::new(EventKind::Modify(ModifyKind::Data(
                notify::event::DataChange::Content,
            )))
            .add_path(source.clone())));
        })
        .unwrap();
    assert!(admitted.get());
    assert!(
        !published,
        "a pre-cutoff hint must reject the delayed snapshot"
    );
    assert_eq!(store.status().unwrap().revision, prior);
    let deadline = Instant::now() + trellis::testing::HANG_BACKSTOP;
    while store.status().unwrap().revision == prior && Instant::now() < deadline {
        work.reconcile_due(&store, &owner, &options, &cancel, true)
            .unwrap();
        std::thread::sleep(Duration::from_millis(20));
    }
    let final_pin = store.status().unwrap().revision;
    assert!(final_pin.index_revision > prior.index_revision);
    let (_, final_source) = store.source_at("a.js", Some(final_pin)).unwrap().unwrap();
    assert_eq!(final_source.text, "function second() {}\n");
}

#[test]
fn post_cutoff_hint_stays_pending_after_first_publication() {
    use notify::{
        Event, EventKind,
        event::{DataChange, ModifyKind},
    };
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let source = workspace.path().join("a.js");
    fs::write(&source, "function first() {}\n").unwrap();
    let store = Store::open_for_tests(state.path(), workspace.path()).unwrap();
    let options = IndexOptions::new(workspace.path().to_owned());
    let cancel = Arc::new(AtomicBool::new(false));
    let owner =
        index_coordinator::establish_serving_session(&store, Some(&options), &cancel).unwrap();
    let mut work = WatcherWork::new(&store, &owner, &options).unwrap();
    // This fixture tests cutoff accounting, not OS notification latency.
    // Both hints enter the same bounded channel, without a late native event
    // invalidating the first capture before its intended post-cutoff hint.
    work.disable_native_watcher_for_tests();
    let before = store.status().unwrap().revision;
    fs::write(&source, "function middle() {}\n").unwrap();
    work.submit_watch_event_for_tests(Ok(Event::new(EventKind::Modify(ModifyKind::Data(
        DataChange::Content,
    )))
    .add_path(source.clone())));
    let accounted = work
        .reconcile_due_with_cutoffs(
            &store,
            &owner,
            &options,
            &cancel,
            true,
            (
                |_, _| {},
                |watch: &trellis::watch::WatchSignals| {
                    fs::write(&source, "function last() {}\n").unwrap();
                    watch.submit_event(Ok(Event::new(EventKind::Modify(ModifyKind::Data(
                        DataChange::Content,
                    )))
                    .add_path(source.clone())));
                },
            ),
        )
        .unwrap();
    assert!(
        !accounted,
        "post-cutoff hint cannot be acknowledged with first capture"
    );
    let middle = store.status().unwrap().revision;
    assert!(middle.index_revision > before.index_revision);
    assert_eq!(
        store
            .source_at("a.js", Some(middle))
            .unwrap()
            .unwrap()
            .1
            .text,
        "function middle() {}\n"
    );
    let deadline = Instant::now() + trellis::testing::HANG_BACKSTOP;
    while store.status().unwrap().revision == middle && Instant::now() < deadline {
        work.reconcile_due(&store, &owner, &options, &cancel, true)
            .unwrap();
        std::thread::sleep(Duration::from_millis(20));
    }
    let latest = store.status().unwrap().revision;
    assert!(latest.index_revision > middle.index_revision);
    assert_eq!(
        store
            .source_at("a.js", Some(latest))
            .unwrap()
            .unwrap()
            .1
            .text,
        "function last() {}\n"
    );
}

#[test]
fn failed_capture_keeps_dirty_generation_for_successful_retry() {
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let source = workspace.path().join("a.js");
    fs::write(&source, "function before() {}\n").unwrap();
    let store = Store::open_for_tests(state.path(), workspace.path()).unwrap();
    let options = IndexOptions::new(workspace.path().to_owned());
    let cancel = Arc::new(AtomicBool::new(false));
    let owner =
        index_coordinator::establish_serving_session(&store, Some(&options), &cancel).unwrap();
    let prior = store.status().unwrap().revision;
    // Change before watcher registration so the initial full wake is the only
    // pending signal, with no dependency on notify delivery or event timing.
    fs::write(&source, "function after() {}\n").unwrap();
    let mut work = WatcherWork::new(&store, &owner, &options).unwrap();
    // A late OS notification for the write above would restart debounce and
    // postpone this deterministic retry; the initial full wake is internal.
    work.disable_native_watcher_for_tests();
    std::thread::sleep(Duration::from_millis(350));
    let failed =
        work.reconcile_due_observed(&store, &owner, &options, &cancel, false, |captured, _| {
            assert_eq!(captured.files[0].path, "a.js");
            cancel.store(true, std::sync::atomic::Ordering::Release);
        });
    assert!(failed.unwrap_err().to_string().contains("cancelled"));
    assert_eq!(
        store.status().unwrap().revision,
        prior,
        "failed capture must not select or acknowledge an unverified snapshot"
    );
    cancel.store(false, std::sync::atomic::Ordering::Release);
    // The scheduler's failure backoff is finite. No extra event or forced
    // inventory is submitted: only the retained dirty generation can retry.
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        work.reconcile_due(&store, &owner, &options, &cancel, false)
            .unwrap(),
        "failed work must leave its dirty full wake pending"
    );
    let selected = store.status().unwrap().revision;
    assert!(selected.index_revision > prior.index_revision);
    assert_eq!(
        store
            .source_at("a.js", Some(selected))
            .unwrap()
            .unwrap()
            .1
            .text,
        "function after() {}\n"
    );
}

#[test]
fn edits_creates_renames_atomic_saves_and_deletes_match_cold_full() {
    use notify::{
        Event, EventKind,
        event::{CreateKind, ModifyKind, RemoveKind, RenameMode},
    };
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path();
    let source = root.join("a.js");
    let second = root.join("b.js");
    let renamed = root.join("c.js");
    let temporary = root.join("a.js.tmp");
    fs::write(
        &source,
        "function start() { return helper(); }\nfunction helper() {}\n",
    )
    .unwrap();
    fs::write(
        root.join("Types.java"),
        "class Stable { Other ref; }\nclass Other {}\n",
    )
    .unwrap();
    let store = Store::open_for_tests(state.path(), root).unwrap();
    let options = IndexOptions::new(root.to_owned());
    let cancel = Arc::new(AtomicBool::new(false));
    let owner =
        index_coordinator::establish_serving_session(&store, Some(&options), &cancel).unwrap();
    let mut work = WatcherWork::new(&store, &owner, &options).unwrap();
    // Each action happens while the prior immutable snapshot is delayed. The
    // injected notify event takes the same bounded ingress as the real watcher.
    for step in 0..5 {
        let prior = store.status().unwrap().revision;
        let admitted = work
            .reconcile_due_observed(&store, &owner, &options, &cancel, true, |_, watch| {
                let event = match step {
                    0 => {
                        fs::write(
                            &source,
                            "function edited() { return helper(); }\nfunction helper() {}\n",
                        )
                        .unwrap();
                        Event::new(EventKind::Modify(ModifyKind::Data(
                            notify::event::DataChange::Content,
                        )))
                        .add_path(source.clone())
                    }
                    1 => {
                        fs::write(&second, "function added() {}\n").unwrap();
                        Event::new(EventKind::Create(CreateKind::File)).add_path(second.clone())
                    }
                    2 => {
                        fs::rename(&second, &renamed).unwrap();
                        Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::Both)))
                            .add_path(second.clone())
                            .add_path(renamed.clone())
                    }
                    3 => {
                        fs::write(
                            &temporary,
                            "function atomic() { return helper(); }\nfunction helper() {}\n",
                        )
                        .unwrap();
                        fs::rename(&temporary, &source).unwrap();
                        Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::Both)))
                            .add_path(temporary.clone())
                            .add_path(source.clone())
                    }
                    _ => {
                        fs::remove_file(&renamed).unwrap();
                        Event::new(EventKind::Remove(RemoveKind::File)).add_path(renamed.clone())
                    }
                };
                watch.submit_event(Ok(event));
            })
            .unwrap();
        assert!(
            !admitted,
            "step {step}: delayed capture cannot account for a new hint"
        );
        assert_eq!(store.status().unwrap().revision, prior);
        let deadline = Instant::now() + trellis::testing::HANG_BACKSTOP;
        while store.status().unwrap().revision == prior && Instant::now() < deadline {
            work.reconcile_due(&store, &owner, &options, &cancel, true)
                .unwrap();
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            store.status().unwrap().revision.index_revision > prior.index_revision,
            "step {step}: changed workspace must publish"
        );
        let cold_state = tempfile::tempdir().unwrap();
        let cold = Store::open_for_tests(cold_state.path(), root).unwrap();
        let cold_job = index_coordinator::IndexJobCoordinator::prepare(&cold, None).unwrap();
        let _cold_session = cold_job.session();
        cold_job.run(&options, &cancel, |_| {}).unwrap();
        assert_eq!(
            store.graph().unwrap(),
            cold.graph().unwrap(),
            "step {step}: selected graph differs from independent cold full"
        );
        let selected = store.evidence_response().unwrap();
        let cold_read = cold.evidence_response().unwrap();
        for path in ["a.js", "b.js", "c.js"] {
            let selected_source = selected
                .source_at(path, None)
                .unwrap()
                .map(|(_, source)| source.text);
            let cold_source = cold_read
                .source_at(path, None)
                .unwrap()
                .map(|(_, source)| source.text);
            assert_eq!(
                selected_source, cold_source,
                "step {step}: {path} source differs"
            );
        }
        // Compare selected typed native and class projections, not only the
        // graph and source text. IDs of a revision are store-specific; compare
        // semantic facts and pin each read to its own selected revision.
        let selected_pin = store.status().unwrap().revision;
        let cold_pin = cold.status().unwrap().revision;
        let mut cases = vec![
            ("Types.java", "java", "Stable"),
            (
                "a.js",
                "javascript",
                if step < 3 { "edited" } else { "atomic" },
            ),
        ];
        if (1..4).contains(&step) {
            cases.push((
                if step == 1 { "b.js" } else { "c.js" },
                "javascript",
                "added",
            ));
        }
        for (path, language, lookup) in cases {
            let selected_declarations = store
                .native_declarations_at(selected_pin, language, lookup)
                .unwrap();
            let cold_declarations = cold
                .native_declarations_at(cold_pin, language, lookup)
                .unwrap();
            assert!(
                !selected_declarations.is_empty(),
                "step {step}: {path} declaration missing"
            );
            let summarized =
                |store: &Store, pin, declarations: Vec<trellis::native_evidence::Declaration>| {
                    declarations
                        .into_iter()
                        .map(|d| {
                            assert_eq!(d.document.path, path);
                            let coverage =
                                store.native_coverage_at(pin, &d.document).unwrap().unwrap();
                            let calls = store.native_calls_at(pin, &d.syntax_id).unwrap();
                            serde_json::json!({
                                "kind": d.kind, "name": d.name, "lookup": d.lookup_key,
                                "range": d.range, "nameRange": d.name_range, "header": d.header,
                                "coverage": {
                                    "state": coverage.state, "requested": coverage.requested,
                                    "selected": coverage.selected,
                                    "supported": coverage.supported_roles,
                                    "observed": coverage.observed_roles,
                                    "diagnostic": coverage.diagnostic,
                                },
                                "calls": calls.into_iter().map(|call| serde_json::json!({
                                    "ordinal": call.ordinal, "range": call.range,
                                    "calleeRange": call.callee_range, "spelling": call.spelling,
                                })).collect::<Vec<_>>(),
                            })
                        })
                        .collect::<Vec<_>>()
                };
            let measured = summarized(&store, selected_pin, selected_declarations);
            let expected = summarized(&cold, cold_pin, cold_declarations);
            assert_eq!(
                measured, expected,
                "step {step}: {path} native projections differ"
            );
            if path == "a.js" {
                assert!(
                    measured.iter().any(|fact| fact["calls"]
                        .as_array()
                        .is_some_and(|calls| !calls.is_empty())),
                    "step {step}: native call comparison must exercise a real call"
                );
            }
        }
        if step == 4 {
            let selected_deleted = store
                .native_declarations_at(selected_pin, "javascript", "added")
                .unwrap();
            let cold_deleted = cold
                .native_declarations_at(cold_pin, "javascript", "added")
                .unwrap();
            assert_eq!(
                selected_deleted, cold_deleted,
                "deleted c.js native declaration must match independent cold full"
            );
            assert!(
                selected_deleted.is_empty(),
                "deleted c.js must not leave a stale pinned native declaration"
            );
        }
        let seed = store
            .graph()
            .unwrap()
            .nodes
            .into_iter()
            .find(|symbol| symbol.name == "Stable" && symbol.path == "Types.java")
            .unwrap()
            .id;
        let diagram = |store: &Store, pin| {
            let mut diagram = serde_json::to_value(
                store
                    .class_diagram_at(&trellis::class_diagram::ClassDiagramRequest {
                        seed: seed.clone(),
                        expected_revision: pin,
                        expanded: vec![],
                        include_unmatched: false,
                        include_hierarchy: true,
                    })
                    .unwrap(),
            )
            .unwrap();
            diagram.as_object_mut().unwrap().remove("revision");
            diagram
        };
        let selected_diagram = diagram(&store, selected_pin);
        assert!(!selected_diagram["nodes"].as_array().unwrap().is_empty());
        assert_eq!(
            selected_diagram,
            diagram(&cold, cold_pin),
            "step {step}: class projection differs from independent cold full"
        );
        selected.finish(()).unwrap();
        cold_read.finish(()).unwrap();
    }
}

fn cli(root: &std::path::Path, home: &std::path::Path, command: &str) -> std::process::Command {
    let mut child =
        trellis::testing::owned(std::process::Command::new(env!("CARGO_BIN_EXE_trellis")));
    child
        .env("HOME", home)
        .env_remove("XDG_CACHE_HOME")
        .env_remove("XDG_DATA_HOME")
        .env("TRELLIS_TEST_DAEMON_PID_FILE", home.join("auto-daemon.pid"))
        .arg(command)
        .arg("--workspace")
        .arg(root);
    child
}

fn request_db_under(dir: &std::path::Path) -> Option<std::path::PathBuf> {
    for entry in fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if path.file_name().is_some_and(|name| name == "requests.db") {
            return Some(path);
        }
        if path.is_dir()
            && let Some(found) = request_db_under(&path)
        {
            return Some(found);
        }
    }
    None
}

#[test]
fn daemon_watcher_keeps_cli_file_cap_and_selected_source_after_edit() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("workspace");
    let home = temp.path().join("home");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&home).unwrap();
    let source = root.join("source.js");
    fs::write(&source, "function before() { return 1; }\n").unwrap();
    // The edit below reaches the daemon only through real OS watcher delivery.
    let indexed = trellis::testing::with_native_watcher(cli(&root, &home, "index"))
        .arg("--max-file-bytes")
        .arg("128")
        .output()
        .unwrap();
    crate::child::assert_cli_success(&indexed, "indexed");
    let first: serde_json::Value = serde_json::from_slice(&indexed.stdout).unwrap();
    assert_eq!(first["status"]["stats"]["files"], 1);
    let previous = first["publishedRevision"]["indexRevision"]
        .as_u64()
        .unwrap();
    fs::write(&source, "function after() { return 2; }\n").unwrap();
    let deadline = Instant::now() + trellis::testing::HANG_BACKSTOP;
    loop {
        let current = cli(&root, &home, "status").output().unwrap();
        crate::child::assert_cli_success(&current, "current");
        let current: serde_json::Value = serde_json::from_slice(&current.stdout).unwrap();
        if current["revision"]["indexRevision"]
            .as_u64()
            .is_some_and(|r| r > previous)
        {
            assert_eq!(current["stats"]["files"], 1);
            assert!(current["catchingUp"].is_boolean());
            // Stop the elected writer before opening a test-process Store.
            let marker = home.join("auto-daemon.pid");
            let pid: u32 = fs::read_to_string(&marker).unwrap().parse().unwrap();
            let data = if cfg!(target_os = "macos") {
                home.join("Library/Application Support/dev.squashmerge.trellis")
            } else {
                home.join(".local/share/trellis")
            };
            let socket = trellis::daemon::SocketPaths::new(&data).socket;
            let peer = std::os::unix::net::UnixStream::connect(&socket).unwrap();
            use std::os::fd::AsRawFd;
            #[cfg(target_os = "macos")]
            let peer_pid = unsafe {
                let mut value: libc::pid_t = 0;
                let mut size = std::mem::size_of_val(&value) as libc::socklen_t;
                assert_eq!(
                    libc::getsockopt(
                        peer.as_raw_fd(),
                        libc::SOL_LOCAL,
                        libc::LOCAL_PEERPID,
                        (&mut value as *mut libc::pid_t).cast(),
                        &mut size
                    ),
                    0
                );
                assert_eq!(size as usize, std::mem::size_of_val(&value));
                value as u32
            };
            #[cfg(target_os = "linux")]
            let peer_pid = unsafe {
                let mut value: libc::ucred = std::mem::zeroed();
                let mut size = std::mem::size_of_val(&value) as libc::socklen_t;
                assert_eq!(
                    libc::getsockopt(
                        peer.as_raw_fd(),
                        libc::SOL_SOCKET,
                        libc::SO_PEERCRED,
                        (&mut value as *mut libc::ucred).cast(),
                        &mut size
                    ),
                    0
                );
                assert_eq!(size as usize, std::mem::size_of_val(&value));
                value.pid as u32
            };
            assert_eq!(peer_pid, pid);
            let ps = std::process::Command::new("/bin/ps")
                .args(["-p", &pid.to_string(), "-o", "command="])
                .output()
                .unwrap();
            assert!(ps.status.success());
            assert_eq!(
                String::from_utf8_lossy(&ps.stdout).trim(),
                format!("{} daemon", env!("CARGO_BIN_EXE_trellis"))
            );
            assert!(trellis::testing::signal_daemon_marker(&marker, libc::SIGTERM).unwrap());
            let until = Instant::now() + trellis::testing::HANG_BACKSTOP;
            while std::os::unix::net::UnixStream::connect(&socket).is_ok() {
                assert!(Instant::now() < until, "daemon did not release its socket");
                std::thread::sleep(Duration::from_millis(20));
            }
            // SIGTERM skipped the daemon's own socket cleanup (#1338).
            trellis::testing::remove_killed_daemon_socket(&socket);
            // Inspect the published source in-process; CLI export no longer exists.
            use trellis::store::topology::{TopologyRoots, WorkspaceIdentity};
            let (cache, data) = if cfg!(target_os = "macos") {
                (
                    home.join("Library/Caches/dev.squashmerge.trellis"),
                    home.join("Library/Application Support/dev.squashmerge.trellis"),
                )
            } else {
                (
                    home.join(".cache/trellis"),
                    home.join(".local/share/trellis"),
                )
            };
            let roots = TopologyRoots::isolated_for_tests(cache, data);
            // The daemon closes its socket before it exits and drops its index
            // admission, so this open can meet its shutdown.
            let store = trellis::testing::retry_admission(|| {
                Store::open(
                    roots.clone(),
                    WorkspaceIdentity::discover(Some(&root), &root)?,
                )
            });
            assert_eq!(
                store.graph().unwrap().files[0].text,
                "function after() { return 2; }\n"
            );
            break;
        }
        assert!(
            Instant::now() < deadline,
            "daemon watcher did not publish edited source"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn empty_checkout_explicit_request_completes_done_at_unchanged_head() {
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let store = Store::open_for_tests(state.path(), workspace.path()).unwrap();
    let options = IndexOptions::new(workspace.path().to_owned());
    let cancel = Arc::new(AtomicBool::new(false));
    let (pin, writer) =
        index_coordinator::reconcile_workspace(&store, &options, &cancel, |_| {}).unwrap();
    writer.verify().unwrap();
    let accepted = store.enqueue_request(&options, None).unwrap();
    assert_eq!(
        index_coordinator::drain_requests(&store, &writer).unwrap(),
        1
    );
    let published = store.status().unwrap().revision;
    assert_eq!(
        published, pin,
        "unchanged explicit FIFO request keeps the head (Decision 0006 §3)"
    );
    assert_eq!(store.status().unwrap().stats.files, 0);
    let row = store.request_by_id(&accepted.id).unwrap().unwrap();
    assert_eq!(row.state, "done");
    assert_eq!(row.revision, Some(published));
}

#[test]
fn periodic_inventory_recovers_unhinted_source_and_absent_ignore_input() {
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path();
    let source = root.join("a.js");
    fs::write(&source, "function before() { return 1; }\n").unwrap();
    fs::write(root.join("b.js"), "function hidden() {}\n").unwrap();
    let store = Store::open_for_tests(state.path(), root).unwrap();
    let options = IndexOptions::new(root.to_owned());
    let cancel = Arc::new(AtomicBool::new(false));
    let owner =
        index_coordinator::establish_serving_session(&store, Some(&options), &cancel).unwrap();
    let mut work = WatcherWork::new(&store, &owner, &options).unwrap();
    assert!(
        work.reconcile_due(&store, &owner, &options, &cancel, true)
            .unwrap()
    );
    let before = store.status().unwrap().revision;
    work.suppress_watch_signals_for_tests(root.join("never-created-watch-root"));
    // Source bytes change without a usable watcher callback. A same-length
    // preserved mtime still has to be discovered by the complete inventory.
    #[cfg(unix)]
    let previous_mtime = {
        use std::os::unix::fs::MetadataExt;
        let stat = fs::metadata(&source).unwrap();
        (stat.mtime(), stat.mtime_nsec())
    };
    fs::write(&source, "function after_() { return 2; }\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let path = std::ffi::CString::new(source.as_os_str().as_bytes()).unwrap();
        let times = [
            libc::timespec {
                tv_sec: 0,
                tv_nsec: libc::UTIME_OMIT,
            },
            libc::timespec {
                tv_sec: previous_mtime.0,
                tv_nsec: previous_mtime.1,
            },
        ];
        assert_eq!(
            unsafe { libc::utimensat(libc::AT_FDCWD, path.as_ptr(), times.as_ptr(), 0) },
            0
        );
    }
    fs::write(root.join(".ignore"), "b.js\n").unwrap();
    assert!(
        !work
            .reconcile_due(&store, &owner, &options, &cancel, false)
            .unwrap(),
        "with lost signals an ordinary pre-periodic tick cannot see the edit"
    );
    // The full inventory, not a watcher hint, discovers both changes.
    let deadline = Instant::now() + trellis::testing::HANG_BACKSTOP;
    while store.status().unwrap().revision == before && Instant::now() < deadline {
        work.force_periodic_inventory_for_tests();
        work.reconcile_due(&store, &owner, &options, &cancel, false)
            .unwrap();
    }
    let current = store.status().unwrap().revision;
    assert!(current.index_revision > before.index_revision);
    assert_eq!(
        store
            .source_at("a.js", Some(current))
            .unwrap()
            .unwrap()
            .1
            .text,
        "function after_() { return 2; }\n"
    );
    assert!(store.source_at("b.js", Some(current)).unwrap().is_none());
    let cold_state = tempfile::tempdir().unwrap();
    let cold = Store::open_for_tests(cold_state.path(), root).unwrap();
    let cold_job = index_coordinator::IndexJobCoordinator::prepare(&cold, None).unwrap();
    let _cold_owner = cold_job.session();
    cold_job.run(&options, &cancel, |_| {}).unwrap();
    assert_eq!(store.graph().unwrap(), cold.graph().unwrap());
    let selected = store.status().unwrap().revision;
    assert_eq!(store.status().unwrap().revision, selected);
    let read = store.evidence_response().unwrap();
    read.source_at("a.js", Some(selected)).unwrap().unwrap();
    read.finish(()).unwrap();
    assert_eq!(
        store.status().unwrap().revision,
        selected,
        "status and pinned source reads are not indexing ingress"
    );
    // No change: the next 60-second maintenance inventory cannot add a revision.
    work.force_periodic_inventory_for_tests();
    assert!(
        work.reconcile_due(&store, &owner, &options, &cancel, false)
            .unwrap()
    );
    assert_eq!(store.status().unwrap().revision, selected);
}

#[test]
fn moved_root_stops_old_work_and_new_spelling_has_distinct_writer() {
    let state = tempfile::tempdir().unwrap();
    let roots = tempfile::tempdir().unwrap();
    let old_root = roots.path().join("old");
    let moved_root = roots.path().join("moved");
    fs::create_dir(&old_root).unwrap();
    fs::write(old_root.join("a.js"), "function original() {}\n").unwrap();
    let old = Store::open_for_tests(state.path(), &old_root).unwrap();
    let options = IndexOptions::new(old_root.clone());
    let cancel = Arc::new(AtomicBool::new(false));
    let owner =
        index_coordinator::establish_serving_session(&old, Some(&options), &cancel).unwrap();
    let mut work = WatcherWork::new(&old, &owner, &options).unwrap();
    let before = old.status().unwrap().revision;
    fs::rename(&old_root, &moved_root).unwrap();
    fs::create_dir(&old_root).unwrap();
    fs::write(old_root.join("a.js"), "function replacement() {}\n").unwrap();
    assert!(
        work.reconcile_due(&old, &owner, &options, &cancel, true)
            .is_err(),
        "old owner must refuse even a forced inventory at replaced pathname"
    );
    assert!(
        old.status().is_err(),
        "old root's selected read cannot serve after the move"
    );
    let relocated = Store::open_for_tests(state.path(), &moved_root).unwrap();
    let relocated_options = IndexOptions::new(moved_root.clone());
    let successor =
        index_coordinator::establish_serving_session(&relocated, Some(&relocated_options), &cancel)
            .unwrap();
    successor.verify().unwrap();
    assert_ne!(relocated.root_id(), old.root_id());
    let selected = relocated.status().unwrap().revision;
    assert_eq!(
        relocated
            .source_at("a.js", Some(selected))
            .unwrap()
            .unwrap()
            .1
            .text,
        "function original() {}\n"
    );
    assert_ne!(selected, before);
    // Root keys are pathname-based. The replacement at the old spelling is
    // not a new owner of the old index; #101's wrong-root residue is separate.
    assert!(old.source_at("a.js", Some(before)).is_err());
    drop(work);
    drop(owner);
}

#[test]
fn daemon_root_loss_busy_transition_retains_resources_until_terminal_commit() {
    let state = tempfile::tempdir().unwrap();
    let roots = tempfile::tempdir().unwrap();
    let root = roots.path().join("original");
    let moved = roots.path().join("moved");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("a.js"), "function before() {}\n").unwrap();
    let store = Store::open_for_tests(state.path(), &root).unwrap();
    let options = IndexOptions::new(root.clone());
    let cancel = Arc::new(AtomicBool::new(false));
    let owner =
        index_coordinator::establish_serving_session(&store, Some(&options), &cancel).unwrap();
    let daemon = trellis::http::new(
        store.clone(),
        options.clone(),
        "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".into(),
        "127.0.0.1:7331".parse().unwrap(),
    )
    .unwrap();
    daemon.retain_serving_session(owner.clone());
    daemon.force_retention_idle_tick_for_tests().unwrap();
    assert_eq!(daemon.root_loss_retirement_for_tests(), (true, true, false));
    let row = store.enqueue_request(&options, None).unwrap();
    let request_path = request_db_under(state.path()).unwrap();
    let blocker = rusqlite::Connection::open(&request_path).unwrap();
    blocker.busy_timeout(Duration::ZERO).unwrap();
    blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
    fs::rename(&root, &moved).unwrap();
    fs::create_dir(&root).unwrap();
    fs::write(root.join("a.js"), "function replacement() {}\n").unwrap();
    assert!(
        daemon.force_root_transition_tick_for_tests().is_err(),
        "held requests.db writer must block the root-loss terminal transition"
    );
    assert_eq!(
        daemon.root_loss_retirement_for_tests(),
        (true, true, false),
        "old resources remain until the accepted queue transition COMMIT is confirmed"
    );
    let read_error = store.status().unwrap_err();
    assert!(
        read_error.to_string().contains("root_changed"),
        "{read_error:#}"
    );
    let claim_error = store.claim_request(&owner).unwrap_err();
    assert!(
        claim_error.to_string().contains("root_changed"),
        "{claim_error:#}"
    );
    let waiting_error = store.request_by_id(&row.id).unwrap_err();
    assert!(
        waiting_error.to_string().contains("root_changed"),
        "{waiting_error:#}"
    );
    let before: String = blocker
        .query_row("SELECT state FROM requests WHERE id=?1", [&row.id], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(
        before, "queued",
        "busy transition cannot partially settle the row"
    );
    blocker.execute_batch("ROLLBACK").unwrap();
    daemon.force_root_transition_tick_for_tests().unwrap();
    assert_eq!(
        daemon.root_loss_retirement_for_tests(),
        (false, false, false)
    );
    // The old Store intentionally rejects normal reads after root loss.
    // Inspect the durable queue row directly without claiming it or serving it.
    let (request_state, error, incarnation): (String, Option<String>, Option<String>) = blocker
        .query_row(
            "SELECT state,error_code,claim_incarnation FROM requests WHERE id=?1",
            [&row.id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(request_state, "failed");
    assert_eq!(error.as_deref(), Some("root_changed"));
    let transition = incarnation.expect("terminal root-loss row needs a transition witness");
    assert!(uuid::Uuid::parse_str(&transition).is_ok());
    assert_ne!(
        transition,
        owner.incarnation().to_string(),
        "root-loss terminal settlement is not an ordinary writer claim"
    );
    let relocated = Store::open_for_tests(state.path(), &moved).unwrap();
    let next_options = IndexOptions::new(moved);
    let next =
        index_coordinator::establish_serving_session(&relocated, Some(&next_options), &cancel)
            .unwrap();
    next.verify().unwrap();
    assert_ne!(relocated.root_id(), store.root_id());
    let pin = relocated.status().unwrap().revision;
    assert_eq!(
        relocated
            .source_at("a.js", Some(pin))
            .unwrap()
            .unwrap()
            .1
            .text,
        "function before() {}\n"
    );
}

#[test]
fn ingress_filters_only_certain_excluded_noise_before_debounce() {
    use notify::{
        Event, EventKind,
        event::{DataChange, ModifyKind, RenameMode},
    };
    use trellis::watch::WatchSignals;
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path();
    fs::create_dir(root.join("target")).unwrap();
    fs::create_dir(root.join(".git")).unwrap();
    fs::create_dir(root.join("node_modules")).unwrap();
    let noise = [
        root.join("target/build.js"),
        root.join(".git/HEAD"),
        root.join("node_modules/module.js"),
    ];
    for path in &noise {
        fs::write(path, "noise").unwrap();
    }
    let mut watch = WatchSignals::new(root.to_owned());
    // This fixture drives the bounded synthetic ingress only. Do not let a
    // live notify callback race the exact generation being acknowledged.
    watch.disable_native_watcher_for_tests();
    let initial = watch.drain();
    assert!(watch.accepted_unacked());
    assert!(watch.acknowledge(&initial));
    assert!(!watch.accepted_unacked());
    let event = |path: &std::path::Path| {
        Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Content)))
            .add_path(path.to_owned())
    };
    for _ in 0..32 {
        for path in &noise {
            watch.submit_event(Ok(event(path)));
        }
    }
    assert!(
        !watch.accepted_unacked(),
        "ignored noise must never occupy the bounded ingress"
    );
    assert_eq!(watch.drain().generation, initial.generation);
    assert!(watch.next_deadline().is_none());
    let source = root.join("a.js");
    fs::write(
        &source,
        "function changed() {}
",
    )
    .unwrap();
    watch.submit_event(Ok(event(&source)));
    assert!(
        watch.accepted_unacked(),
        "source intent exists before debounce/drain"
    );
    assert!(!watch.batch_ready_at(Instant::now()));
    let received = watch.drain();
    assert!(received.generation > initial.generation);
    assert!(watch.acknowledge(&received));
    assert!(!watch.accepted_unacked());
    // One missing rename endpoint is uncertain, even when the other endpoint
    // sits under an excluded subtree.
    watch.submit_event(Ok(Event::new(EventKind::Modify(ModifyKind::Name(
        RenameMode::Both,
    )))
    .add_path(noise[0].clone())
    .add_path(root.join("missing.js"))));
    assert!(watch.accepted_unacked());
    assert!(watch.drain().full);
}

/// #1865: a change to a rules file wakes the worker, which compares the checkout's rules after
/// each step, and asks for no capture. Nothing else under `.trellis/` does either.
#[test]
fn a_rules_file_change_only_wakes_the_worker() {
    use notify::{
        Event, EventKind,
        event::{AccessKind, CreateKind, DataChange, ModifyKind, RemoveKind, RenameMode},
    };
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use trellis::watch::WatchSignals;
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path();
    for dir in ["apps/web", "node_modules/pkg/.trellis", ".trellis/cache"] {
        fs::create_dir_all(root.join(dir)).unwrap();
    }
    let mut watch = WatchSignals::synthetic_for_tests(root.to_owned());
    let woken = Arc::new(AtomicUsize::new(0));
    let count = woken.clone();
    watch.set_waker(Arc::new(move || {
        count.fetch_add(1, Ordering::AcqRel);
    }));
    let initial = watch.drain();
    assert!(watch.acknowledge(&initial));
    let wakes = |kind: EventKind, paths: &[&str]| {
        let before = woken.load(Ordering::Acquire);
        watch.submit_event(Ok(paths.iter().fold(Event::new(kind), |event, path| {
            event.add_path(root.join(path))
        })));
        assert!(!watch.accepted_unacked(), "{kind:?} {paths:?}: captured");
        woken.load(Ordering::Acquire) - before
    };
    let create = EventKind::Create(CreateKind::File);
    let edit = EventKind::Modify(ModifyKind::Data(DataChange::Content));
    let rename = EventKind::Modify(ModifyKind::Name(RenameMode::Both));
    let remove = EventKind::Remove(RemoveKind::File);
    for app in ["", "apps/web/"] {
        let dir = format!("{app}.trellis");
        let rules = format!("{dir}/rules.toml");
        let new = format!("{dir}/rules.toml.new");
        fs::create_dir_all(root.join(&dir)).unwrap();
        // Its first file may be created before the new directory is watched.
        assert_eq!(wakes(EventKind::Create(CreateKind::Folder), &[&dir]), 1);
        fs::write(root.join(&rules), "version = 1\n").unwrap();
        assert_eq!(wakes(create, &[&rules]), 1, "{rules}");
        assert_eq!(wakes(edit, &[&rules]), 1, "{rules}");
        fs::write(root.join(&new), "version = 1\n").unwrap();
        assert_eq!(wakes(create, &[&new]), 0, "{new}");
        assert_eq!(wakes(edit, &[&new]), 0, "{new}");
        fs::rename(root.join(&new), root.join(&rules)).unwrap();
        assert_eq!(wakes(rename, &[&new, &rules]), 1, "{rules}");
        // The worker reads the file after each wake: that must not wake it again.
        assert_eq!(wakes(EventKind::Access(AccessKind::Read), &[&rules]), 0);
        fs::remove_file(root.join(&rules)).unwrap();
        assert_eq!(wakes(remove, &[&rules]), 1, "{rules}");
        // A directory moved here from another excluded place reports only the two ends.
        fs::remove_dir_all(root.join(&dir)).unwrap();
        fs::create_dir_all(root.join("target/moved")).unwrap();
        fs::write(root.join("target/moved/rules.toml"), "version = 1\n").unwrap();
        fs::rename(root.join("target/moved"), root.join(&dir)).unwrap();
        assert_eq!(wakes(rename, &["target/moved", &dir]), 1, "{dir}");
        let other = format!("{dir}/producers.toml");
        fs::write(root.join(&other), "").unwrap();
        for kind in [create, edit] {
            assert_eq!(wakes(kind, &[&other]), 0, "{other}");
        }
    }
    // No app's: capture never descends into these directories.
    for path in [
        "node_modules/pkg/.trellis/rules.toml",
        ".trellis/cache/rules.toml",
        ".trellis/cache/.trellis/rules.toml",
    ] {
        fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
        fs::write(root.join(path), "version = 1\n").unwrap();
        assert_eq!(wakes(edit, &[path]), 0, "{path}");
    }
}

#[test]
fn transient_build_output_during_capture_does_not_hide_concurrent_source() {
    use notify::{
        Event, EventKind,
        event::{CreateKind, ModifyKind, RemoveKind},
    };
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path();
    for dir in ["target", "dist"] {
        fs::create_dir(root.join(dir)).unwrap();
        fs::write(root.join(dir).join("ignored.js"), "function ignored() {}\n").unwrap();
    }
    let source = root.join("a.js");
    fs::write(&source, "function before() {}\n").unwrap();
    let store = trellis::testing::retry_admission(|| Store::open_for_tests(state.path(), root));
    let options = IndexOptions::new(root.to_owned());
    let cancel = Arc::new(AtomicBool::new(false));
    let owner =
        index_coordinator::establish_serving_session(&store, Some(&options), &cancel).unwrap();
    let mut work = WatcherWork::new(&store, &owner, &options).unwrap();
    work.disable_native_watcher_for_tests();
    work.reconcile_due(&store, &owner, &options, &cancel, true)
        .unwrap();
    let before = store.status().unwrap().revision;
    let published = work
        .reconcile_due_observed(&store, &owner, &options, &cancel, true, |capture, watch| {
            assert_eq!(capture.files.len(), 1);
            for dir in ["target", "dist"] {
                let path = root.join(dir).join("gone.js");
                fs::write(&path, "function transient() {}\n").unwrap();
                fs::remove_file(&path).unwrap();
                for kind in [
                    EventKind::Create(CreateKind::File),
                    EventKind::Remove(RemoveKind::File),
                ] {
                    watch.submit_event(Ok(Event::new(kind).add_path(path.clone())));
                }
            }
            assert!(!watch.accepted_unacked(), "output raised inventory intent");
            fs::write(&source, "function after() {}\n").unwrap();
            watch.submit_event(Ok(
                Event::new(EventKind::Modify(ModifyKind::Any)).add_path(source.clone())
            ));
            assert!(watch.accepted_unacked(), "source intent was lost");
        })
        .unwrap();
    assert!(
        !published,
        "the concurrent source must invalidate the capture"
    );
    assert_eq!(store.status().unwrap().revision, before);
    work.reconcile_due(&store, &owner, &options, &cancel, true)
        .unwrap();
    assert_eq!(
        store.source_at("a.js", None).unwrap().unwrap().1.text,
        "function after() {}\n"
    );
    assert!(
        store
            .source_at("target/ignored.js", None)
            .unwrap()
            .is_none()
    );
    assert!(store.source_at("dist/ignored.js", None).unwrap().is_none());
}

/// #2099: once a comparison is complete, also one that publishes nothing, writing to an ignored
/// folder doesn't stop an attempt. A source file does, and so does an ignore file,
/// after which a file it used to cover is indexed with its newest content.
#[test]
fn changes_in_an_ignored_folder_do_not_stop_an_attempt() {
    use notify::{
        Event, EventKind,
        event::{CreateKind, DataChange, ModifyKind},
    };
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path();
    fs::create_dir(root.join("cache")).unwrap();
    fs::write(root.join(".gitignore"), "cache/\n").unwrap();
    fs::write(root.join("cache/kept.js"), "function kept() {}\n").unwrap();
    fs::write(root.join("a.js"), "function a() {}\n").unwrap();
    let store = trellis::testing::retry_admission(|| Store::open_for_tests(state.path(), root));
    let options = IndexOptions::new(root.to_owned());
    let cancel = Arc::new(AtomicBool::new(false));
    let owner =
        index_coordinator::establish_serving_session(&store, Some(&options), &cancel).unwrap();
    let mut work = WatcherWork::new(&store, &owner, &options).unwrap();
    work.disable_native_watcher_for_tests();
    let edit = |path: &str, text: &str| {
        fs::write(root.join(path), text).unwrap();
        Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Content)))
            .add_path(root.join(path))
    };
    // One attempt, during which `change` happens; whether it completed.
    let mut attempt = |change: &dyn Fn(&trellis::watch::WatchSignals)| {
        work.reconcile_due_observed(&store, &owner, &options, &cancel, true, |_, watch| {
            change(watch)
        })
        .unwrap()
    };
    let head = || store.status().unwrap().revision;
    let first = head();
    let noise = |watch: &trellis::watch::WatchSignals| {
        watch.submit_event(Ok(edit("cache/kept.js", "function kept() { k(); }\n")));
        fs::write(root.join("cache/new.js"), "function n() {}\n").unwrap();
        watch.submit_event(Ok(
            Event::new(EventKind::Create(CreateKind::File)).add_path(root.join("cache/new.js"))
        ));
    };
    assert!(!attempt(&noise), "every change counts before a comparison");
    assert!(attempt(&|_| {}));
    assert_eq!(head(), first, "an unchanged comparison");

    edit("a.js", "function b() {}\n");
    assert!(attempt(&noise));
    let second = head();
    assert_ne!(second, first);

    let stopped = |watch: &trellis::watch::WatchSignals| {
        watch.submit_event(Ok(edit("a.js", "function c() {}\n")));
    };
    assert!(!attempt(&stopped));
    assert_eq!(head(), second);
    assert!(attempt(&|_| {}));

    let uncovered = |watch: &trellis::watch::WatchSignals| {
        watch.submit_event(Ok(edit(".gitignore", "")));
    };
    assert!(!attempt(&uncovered));
    let kept = |watch: &trellis::watch::WatchSignals| {
        watch.submit_event(Ok(edit("cache/kept.js", "function newest() {}\n")));
    };
    assert!(!attempt(&kept), "the old rules no longer hold");
    assert!(attempt(&|_| {}));
    let (_, file) = store.source_at("cache/kept.js", None).unwrap().unwrap();
    assert_eq!(file.text, "function newest() {}\n");
}

/// #2099: a folder created during an attempt, into which something keeps writing, stops
/// indexing at most once if the ignore rules leave it out. One they let in is indexed.
#[test]
fn a_new_left_out_folder_stops_indexing_once() {
    use notify::{Event, EventKind, event::CreateKind};
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path();
    fs::write(root.join(".gitignore"), "out/\n!.storybook\n").unwrap();
    fs::write(root.join("a.js"), "function a() {}\n").unwrap();
    let store = trellis::testing::retry_admission(|| Store::open_for_tests(state.path(), root));
    let options = IndexOptions::new(root.to_owned());
    let cancel = Arc::new(AtomicBool::new(false));
    let owner =
        index_coordinator::establish_serving_session(&store, Some(&options), &cancel).unwrap();
    let mut work = WatcherWork::new(&store, &owner, &options).unwrap();
    work.disable_native_watcher_for_tests();
    assert!(
        work.reconcile_due(&store, &owner, &options, &cancel, true)
            .unwrap()
    );
    let files = std::cell::Cell::new(0);
    for (folder, left_out) in [
        (".cache", true),
        ("out", true),
        (".storybook", false),
        ("lib", false),
    ] {
        fs::write(
            root.join("a.js"),
            format!("function a() {{}} // {folder}\n"),
        )
        .unwrap();
        // Every attempt meets one more new file, and the first one the new folder as well.
        let mut attempt = |writes: bool| {
            work.reconcile_due_observed(&store, &owner, &options, &cancel, true, |_, watch| {
                if !writes {
                    return;
                }
                let new = |kind, path: std::path::PathBuf| {
                    watch.submit_event(Ok(Event::new(EventKind::Create(kind)).add_path(path)));
                };
                if !root.join(folder).exists() {
                    fs::create_dir(root.join(folder)).unwrap();
                    new(CreateKind::Folder, root.join(folder));
                }
                files.set(files.get() + 1);
                let file = root.join(folder).join(format!("f{}.js", files.get()));
                fs::write(&file, "function f() {}\n").unwrap();
                new(CreateKind::File, file);
            })
            .unwrap()
        };
        assert!(!attempt(true), "{folder}: the folder itself counts");
        assert_eq!(attempt(true), left_out, "{folder}");
        if !left_out {
            assert!(attempt(false), "{folder}");
        }
        let (_, source) = store.source_at("a.js", None).unwrap().unwrap();
        assert!(source.text.contains(folder), "{folder} was not published");
        let written = format!("{folder}/f{}.js", files.get());
        assert_eq!(
            store.source_at(&written, None).unwrap().is_some(),
            !left_out,
            "{written}"
        );
    }
}

/// #2099, with the operating system's own events: an edit is published while something keeps
/// writing new files into a hidden folder. Each attempt sees such an event before it goes on.
#[test]
fn an_edit_is_published_while_a_hidden_folder_is_written() {
    use notify::{RecursiveMode, Watcher};
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path();
    fs::create_dir(root.join(".cache")).unwrap();
    fs::write(root.join("a.js"), "function before() {}\n").unwrap();
    let store = trellis::testing::retry_admission(|| Store::open_for_tests(state.path(), root));
    let options = IndexOptions::new(root.to_owned());
    let cancel = Arc::new(AtomicBool::new(false));
    let owner =
        index_coordinator::establish_serving_session(&store, Some(&options), &cancel).unwrap();
    let mut work = WatcherWork::new(&store, &owner, &options).unwrap();
    // Late events of the setup above can stop an attempt.
    trellis::testing::wait_until("the first comparison", || {
        work.reconcile_due(&store, &owner, &options, &cancel, true)
            .unwrap()
    });

    let (seen, events) = std::sync::mpsc::channel();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        let _ = seen.send(event);
    })
    .unwrap();
    watcher
        .watch(&root.join(".cache"), RecursiveMode::Recursive)
        .unwrap();
    fs::write(root.join("a.js"), "function after() {}\n").unwrap();
    let mut files = 0;
    trellis::testing::wait_until("the edit is published", || {
        work.reconcile_due_observed(&store, &owner, &options, &cancel, true, |_, _| {
            files += 1;
            let name = format!("f{files}.js");
            fs::write(root.join(".cache").join(&name), "function f() {}\n").unwrap();
            loop {
                let event = events
                    .recv_timeout(trellis::testing::HANG_BACKSTOP)
                    .unwrap()
                    .unwrap();
                if event.paths.iter().any(|path| path.ends_with(&name)) {
                    break;
                }
            }
        })
        .unwrap();
        let (_, source) = store.source_at("a.js", None).unwrap().unwrap();
        source.text.contains("after")
    });
    assert!(
        store
            .source_at(&format!(".cache/f{files}.js"), None)
            .unwrap()
            .is_none()
    );
}

#[test]
fn build_output_filter_preserves_ignore_changes_and_source_renames() {
    use notify::{
        Event, EventKind,
        event::{ModifyKind, RenameMode},
    };
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path();
    for dir in [
        "target",
        "dist",
        "src/main/java/target",
        "src/test/java/dist",
        "src/testFixtures/java/build",
    ] {
        fs::create_dir_all(root.join(dir)).unwrap();
        fs::write(root.join(dir).join("Example.java"), "class Example {}\n").unwrap();
    }
    fs::write(root.join(".gitignore"), "!target/\n!dist/\n").unwrap();
    // Nested rules and negations apply in the Java exception, unlike root output.
    fs::write(root.join("src/.gitignore"), "*.java\n").unwrap();
    let nested_ignore = root.join("src/main/java/.gitignore");
    fs::write(&nested_ignore, "!target/\n!target/Example.java\n").unwrap();
    let store = trellis::testing::retry_admission(|| Store::open_for_tests(state.path(), root));
    let options = IndexOptions::new(root.to_owned());
    let cancel = Arc::new(AtomicBool::new(false));
    let owner =
        index_coordinator::establish_serving_session(&store, Some(&options), &cancel).unwrap();
    let mut work = WatcherWork::new(&store, &owner, &options).unwrap();
    work.disable_native_watcher_for_tests();
    work.reconcile_due(&store, &owner, &options, &cancel, true)
        .unwrap();
    let included = |path: &str| store.source_at(path, None).unwrap().is_some();
    assert!(!included("target/Example.java"));
    assert!(!included("dist/Example.java"));
    assert!(included("src/main/java/target/Example.java"));
    assert!(!included("src/test/java/dist/Example.java"));
    assert!(!included("src/testFixtures/java/build/Example.java"));

    fs::write(&nested_ignore, "").unwrap();
    work.submit_watch_event_for_tests(Ok(
        Event::new(EventKind::Modify(ModifyKind::Any)).add_path(nested_ignore.clone())
    ));
    assert!(work.accepted_watch_intent(&options));
    work.reconcile_due(&store, &owner, &options, &cancel, true)
        .unwrap();
    assert!(!included("src/main/java/target/Example.java"));
    fs::write(&nested_ignore, "!target/\n!target/Example.java\n").unwrap();
    work.submit_watch_event_for_tests(Ok(
        Event::new(EventKind::Modify(ModifyKind::Any)).add_path(nested_ignore)
    ));
    assert!(work.accepted_watch_intent(&options));
    work.reconcile_due(&store, &owner, &options, &cancel, true)
        .unwrap();
    assert!(included("src/main/java/target/Example.java"));

    // Moves in either direction must re-inventory both the admitted source
    // endpoint and the excluded endpoint, including the one that vanished.
    let source = root.join("moved.java");
    let output = root.join("target/Example.java");
    fs::rename(&output, &source).unwrap();
    let renamed = EventKind::Modify(ModifyKind::Name(RenameMode::Both));
    work.submit_watch_event_for_tests(Ok(Event::new(renamed)
        .add_path(output.clone())
        .add_path(source.clone())));
    assert!(work.accepted_watch_intent(&options));
    work.reconcile_due(&store, &owner, &options, &cancel, true)
        .unwrap();
    assert!(included("moved.java"));
    fs::rename(&source, &output).unwrap();
    work.submit_watch_event_for_tests(Ok(Event::new(renamed).add_path(source).add_path(output)));
    assert!(work.accepted_watch_intent(&options));
    work.reconcile_due(&store, &owner, &options, &cancel, true)
        .unwrap();
    assert!(!included("moved.java"));
    assert!(!included("target/Example.java"));
}

#[test]
fn excluded_unselected_artifact_does_not_schedule_native_work() {
    use notify::{
        Event, EventKind,
        event::{DataChange, ModifyKind},
    };
    use trellis::watch::WatchSignals;
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path();
    fs::create_dir(root.join("target")).unwrap();
    let artifact = root.join("target/index.scip");
    fs::write(&artifact, "unselected input").unwrap();
    let mut watch = WatchSignals::new(root.to_owned());
    // This fixture drives the bounded synthetic ingress only. The OS can
    // report the setup writes above after the acknowledgement below, so a live
    // notify callback would race the exact generation being acknowledged.
    watch.disable_native_watcher_for_tests();
    let initial = watch.drain();
    assert!(watch.acknowledge(&initial));
    assert!(
        !watch.accepted_unacked(),
        "the acknowledgement left ingress pending: {:?}",
        watch.drain()
    );
    // With native delivery off this event is the only ingress, so any
    // acceptance below is this event.
    watch.submit_event(Ok(Event::new(EventKind::Modify(ModifyKind::Data(
        DataChange::Content,
    )))
    .add_path(artifact.clone())));
    assert!(
        !watch.accepted_unacked(),
        "the excluded artifact event for {} was accepted after acknowledged generation {}: \
         pending {:?}",
        artifact.display(),
        watch.acknowledged_generation(),
        watch.drain()
    );
}

#[test]
fn accepted_watcher_intent_before_debounce_preempts_writer_unit() {
    use notify::{
        Event, EventKind,
        event::{DataChange, ModifyKind},
    };
    use std::sync::{Mutex, mpsc};
    use trellis::index_coordinator::{self, IndexJobCoordinator};
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    fs::create_dir(&workspace).unwrap();
    let source = workspace.join("a.js");
    fs::write(&source, "function source() {}\n").unwrap();
    let store = Store::open_for_tests(&temp.path().join("state"), &workspace).unwrap();
    store.set_retention_clock_for_tests(1000, 0);
    let options = IndexOptions::new(workspace);
    let cancel = Arc::new(AtomicBool::new(false));
    let session =
        index_coordinator::establish_serving_session(&store, Some(&options), &cancel).unwrap();
    let old = store.status().unwrap().revision;
    // A real change supersedes `old`, leaving retention work for maintenance;
    // an unchanged run would keep `old` as head (Decision 0006 §3).
    fs::write(&source, "function superseding() {}\n").unwrap();
    IndexJobCoordinator::prepare_with_session(&store, None, session.clone())
        .unwrap()
        .run_serving(&options, &cancel, |_| {})
        .unwrap();
    assert!(store.status().unwrap().revision.index_revision > old.index_revision);
    let mut work = WatcherWork::new(&store, &session, &options).unwrap();
    work.disable_native_watcher_for_tests();
    work.reconcile_due(&store, &session, &options, &cancel, true)
        .unwrap();
    assert!(!work.accepted_watch_intent(&options));
    let work = Arc::new(Mutex::new(work));
    let (entered_tx, entered_rx) = mpsc::sync_channel(1);
    let (release_tx, release_rx) = mpsc::sync_channel(1);
    store.set_maintenance_before_writer_hook_for_tests(move || {
        entered_tx.send(()).unwrap();
        release_rx.recv().unwrap();
    });
    store.set_retention_clock_for_tests(1900, 900);
    let worker_store = store.clone();
    let worker_session = session.clone();
    let worker_options = options.clone();
    let worker_watch = work.clone();
    let maintenance = std::thread::spawn(move || {
        index_coordinator::cooperative_maintenance_unit(&worker_store, &worker_session, || {
            !worker_watch
                .lock()
                .unwrap()
                .accepted_watch_intent(&worker_options)
        })
    });
    entered_rx
        .recv_timeout(trellis::testing::HANG_BACKSTOP)
        .unwrap();
    fs::write(&source, "function changed() {}\n").unwrap();
    let event = Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Content)))
        .add_path(source.clone());
    work.lock().unwrap().submit_watch_event_for_tests(Ok(event));
    assert!(
        work.lock().unwrap().accepted_watch_intent(&options),
        "accepted before debounce/drain"
    );
    release_tx.send(()).unwrap();
    assert_eq!(
        maintenance.join().unwrap().unwrap(),
        trellis::store::MaintenanceOutcome::Deferred
    );
    assert!(
        store.source_at("a.js", Some(old)).unwrap().is_some(),
        "no retention before watch ACK"
    );
    assert!(
        work.lock()
            .unwrap()
            .reconcile_due(&store, &session, &options, &cancel, true)
            .unwrap()
    );
    assert!(!work.lock().unwrap().accepted_watch_intent(&options));
    let selected = store.status().unwrap().revision;
    assert!(selected.index_revision > old.index_revision);
    let (_, captured) = store.source_at("a.js", Some(selected)).unwrap().unwrap();
    assert_eq!(captured.text, "function changed() {}\n");
    // After the verified fresh watcher publication and ACK, debt advances.
    assert_eq!(
        index_coordinator::cooperative_maintenance_unit(&store, &session, || !work
            .lock()
            .unwrap()
            .accepted_watch_intent(&options))
        .unwrap(),
        trellis::store::MaintenanceOutcome::Progress
    );
}

#[test]
fn failed_ack_keeps_periodic_inventory_due_until_certified_full_ack() {
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let source = workspace.path().join("a.js");
    fs::write(&source, "function before() {}\n").unwrap();
    let store = Store::open_for_tests(state.path(), workspace.path()).unwrap();
    let options = IndexOptions::new(workspace.path().to_owned());
    let cancel = Arc::new(AtomicBool::new(false));
    let owner =
        index_coordinator::establish_serving_session(&store, Some(&options), &cancel).unwrap();
    let mut work = WatcherWork::new(&store, &owner, &options).unwrap();
    work.disable_native_watcher_for_tests();
    work.force_periodic_inventory_for_tests();
    assert!(work.periodic_inventory_due_for_tests());
    assert!(
        !work
            .reconcile_due_with_cutoffs(
                &store,
                &owner,
                &options,
                &cancel,
                false,
                (
                    |_, _| {},
                    |watch| {
                        watch.submit_event(Ok(notify::Event::new(notify::EventKind::Modify(
                            notify::event::ModifyKind::Data(notify::event::DataChange::Content),
                        ))
                        .add_path(source.clone())));
                    }
                ),
            )
            .unwrap()
    );
    assert!(
        work.periodic_inventory_due_for_tests(),
        "unacknowledged full work cannot reset the periodic marker"
    );
    assert!(
        work.reconcile_due(&store, &owner, &options, &cancel, true)
            .unwrap()
    );
    assert!(!work.periodic_inventory_due_for_tests());
}

/// How long the nested-checkout test waits for an edit's OS file event
/// before it runs the periodic inventory instead. It chooses which product
/// path delivers the edit and bounds no outcome.
const EVENT_GRACE: Duration = Duration::from_secs(5);

/// One checkout's watcher owner: its store, writer session and native
/// `WatcherWork`.
struct Checkout {
    _state: tempfile::TempDir,
    store: Store,
    session: Arc<trellis::store::topology::WriterSession>,
    options: IndexOptions,
    work: WatcherWork,
}

impl Checkout {
    /// Open `root` with a native watcher and publish its startup inventory.
    /// The periodic inventory is then pushed out of reach, so only an OS
    /// event drives a reconciliation until the test forces an inventory.
    fn open(root: &std::path::Path, cancel: &Arc<AtomicBool>) -> Self {
        let state = tempfile::tempdir().unwrap();
        let store = Store::open_for_tests(state.path(), root).unwrap();
        let options = IndexOptions::new(root.to_path_buf());
        let session =
            index_coordinator::establish_serving_session(&store, Some(&options), cancel).unwrap();
        let mut work = WatcherWork::new(&store, &session, &options).unwrap();
        // Registration is checked apart from delivery: a watcher that failed
        // to register runs degraded, and the forced inventory would still
        // publish every change, hiding the failure.
        assert!(
            !work.watcher_degraded(),
            "{}: the native watcher did not register (Trellis defect, not a lost OS event)",
            root.display()
        );
        assert!(
            work.reconcile_due(&store, &session, &options, cancel, true)
                .unwrap()
        );
        work.delay_periodic_inventory_for_tests();
        Self {
            _state: state,
            store,
            session,
            options,
            work,
        }
    }

    /// Run one ordinary watcher tick; with `inventory`, first make the
    /// periodic full inventory due, as 60 s without one would.
    fn tick(&mut self, cancel: &Arc<AtomicBool>, inventory: bool) -> anyhow::Result<bool> {
        if inventory {
            self.work.force_periodic_inventory_for_tests();
        }
        self.work
            .reconcile_due(&self.store, &self.session, &self.options, cancel, false)
    }

    /// The published text of `path`, if any. A store error fails the test
    /// with that error: only this thread publishes.
    fn text(&self, path: &str) -> Option<String> {
        let selected = self.store.status().unwrap().revision;
        let source = self.store.source_at(path, Some(selected)).unwrap();
        source.map(|(_, source)| source.text)
    }
}

/// Which product path made a checkout see a change.
#[derive(Clone, Copy, Debug, PartialEq)]
enum SeenBy {
    Event,
    Inventory,
}

/// Tick each checkout until `seen` holds for it: first on OS events alone,
/// for up to [`EVENT_GRACE`], then with the periodic inventory forced. A
/// change neither path delivers within the hang backstop is a Trellis defect.
fn see(
    checkouts: &mut [(&str, &mut Checkout)],
    cancel: &Arc<AtomicBool>,
    what: &str,
    seen: impl Fn(&str, &Checkout, anyhow::Result<bool>) -> bool,
) -> Vec<SeenBy> {
    let mut by = vec![None; checkouts.len()];
    let started = Instant::now();
    loop {
        let inventory = started.elapsed() >= EVENT_GRACE;
        for ((name, checkout), by) in checkouts.iter_mut().zip(by.iter_mut()) {
            if by.is_none() {
                let ticked = checkout.tick(cancel, inventory);
                if seen(name, checkout, ticked) {
                    *by = Some(if inventory {
                        SeenBy::Inventory
                    } else {
                        SeenBy::Event
                    });
                }
            }
        }
        if by.iter().all(Option::is_some) {
            return by.into_iter().flatten().collect();
        }
        let missing: Vec<_> = checkouts
            .iter()
            .zip(&by)
            .filter(|(_, by)| by.is_none())
            .map(|((name, _), _)| *name)
            .collect();
        assert!(
            started.elapsed() < trellis::testing::HANG_BACKSTOP,
            "{what}: neither an OS event nor the periodic inventory made {missing:?} see it \
             (Trellis defect)"
        );
        std::thread::sleep(Duration::from_millis(30));
    }
}

/// The product guarantee for a checkout nested inside another watched
/// checkout, with real OS delivery: each sees an edit inside the inner
/// checkout, and the inner one sees its root move, through its watcher's
/// event or, when the host loses that event, through the periodic inventory
/// that covers lost events (#1654). A forced inventory stands in for 60 s
/// without one. Under heavy load macOS's file-event
/// service drops file events with no rescan notice and delays the rest, so
/// this cannot wait on an event alone. Which path delivered each change is
/// reported, with whether an unrelated witness watcher saw its own edit
/// within the grace: when it did not, the host delivered nothing then. The
/// path form of nested events is checked with synthetic delivery in
/// `watch::notify9_tests`.
#[test]
fn a_nested_checkout_sees_its_own_edit_and_root_change_by_event_or_inventory() {
    let roots = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(roots.path()).unwrap();
    let outer_root = base.join("outer");
    let inner_root = outer_root.join("inner");
    let witness_root = base.join("witness");
    fs::create_dir_all(&inner_root).unwrap();
    fs::create_dir_all(&witness_root).unwrap();
    fs::write(inner_root.join("a.js"), "function before() {}\n").unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let mut outer = Checkout::open(&outer_root, &cancel);
    let mut inner = Checkout::open(&inner_root, &cancel);
    assert_eq!(
        outer.text("inner/a.js").as_deref(),
        Some("function before() {}\n")
    );
    let mut witness = trellis::watch::WatchSignals::new(witness_root.clone());
    assert!(witness.watching(), "the witness watcher did not register");
    // The inner watcher registered under an already watched outer root, and
    // both are still registered natively once both exist.
    for (name, checkout) in [("outer", &outer), ("inner", &inner)] {
        assert!(
            !checkout.work.watcher_degraded(),
            "{name}: the native watcher is degraded before the edit (Trellis defect, not a lost OS \
             event)"
        );
    }
    let witness_saw = |witness: &mut trellis::watch::WatchSignals, name: &str| {
        witness.drain().paths.contains(std::path::Path::new(name))
    };

    let after = "function after() {}\n";
    fs::write(inner_root.join("a.js"), after).unwrap();
    fs::write(witness_root.join("edit.js"), after).unwrap();
    let edit = see(
        &mut [("inner", &mut inner), ("outer", &mut outer)],
        &cancel,
        "the inner edit",
        |name, checkout, ticked| {
            ticked.unwrap();
            let path = if name == "inner" {
                "a.js"
            } else {
                "inner/a.js"
            };
            checkout.text(path).as_deref() == Some(after)
        },
    );
    let edit_witness = witness_saw(&mut witness, "edit.js");

    fs::write(witness_root.join("move.js"), after).unwrap();
    fs::rename(&inner_root, base.join("moved")).unwrap();
    // Every watcher tick first verifies the checkout's root, so the next tick
    // fails however it is woken. What wakes it is the root-change event or,
    // when the host drops that, the periodic inventory.
    let started = Instant::now();
    while started.elapsed() < EVENT_GRACE && !inner.work.accepted_watch_intent(&inner.options) {
        std::thread::sleep(Duration::from_millis(30));
    }
    let moved = if inner.work.accepted_watch_intent(&inner.options) {
        SeenBy::Event
    } else {
        SeenBy::Inventory
    };
    assert!(inner.tick(&cancel, moved == SeenBy::Inventory).is_err());
    let lost = inner.store.status().unwrap_err();
    assert!(format!("{lost:#}").contains("root_changed"), "{lost:#}");
    let move_witness = witness_saw(&mut witness, "move.js");
    eprintln!(
        "nested checkout: edit seen by (inner, outer) {edit:?}, witness event {edit_witness}; \
         root move woke the watcher by {moved:?}, witness event {move_witness}"
    );
}
