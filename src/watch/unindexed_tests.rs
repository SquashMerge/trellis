//! #2099: which changes ingress drops after a comparison, and when it stops dropping them.
use super::super::{Ingress, Waker, WatchSignals};
use super::*;
use crate::{indexer::IndexOptions, model::CancelFlag};
use notify::event::{
    AccessKind, AccessMode, CreateKind, DataChange, Flag, MetadataKind, RemoveKind, RenameMode,
};
use std::sync::atomic::{AtomicUsize, Ordering};

const EDIT: EventKind = EventKind::Modify(ModifyKind::Data(DataChange::Content));
const TOUCH: EventKind = EventKind::Modify(ModifyKind::Metadata(MetadataKind::Any));
const WRITTEN: EventKind = EventKind::Access(AccessKind::Close(AccessMode::Write));
const CREATE: EventKind = EventKind::Create(CreateKind::File);
const REMOVE: EventKind = EventKind::Remove(RemoveKind::File);
/// What macOS reports for either end of a rename, and Linux for an end alone.
const RENAME: EventKind = EventKind::Modify(ModifyKind::Name(RenameMode::Any));
const RENAME_BOTH: EventKind = EventKind::Modify(ModifyKind::Name(RenameMode::Both));

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    watch: WatchSignals,
}

fn write(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// A checkout with an ignored, a hidden and an always excluded folder, and a log file, whose
/// first comparison is complete.
fn fixture() -> Fixture {
    let temp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    fixture_at(temp, root)
}

fn fixture_at(temp: tempfile::TempDir, root: PathBuf) -> Fixture {
    for (path, text) in [
        (".gitignore", "cache/\n*.log\n"),
        ("src/a.ts", "export function a() {}\n"),
        ("src/data.csv", "1\n"),
        ("package.json", "{}\n"),
        ("run.log", "start\n"),
        ("cache/deep/entry.js", "function cached() {}\n"),
        ("cache/.gitignore", "*\n"),
        (".next/trace", "{}\n"),
        ("node_modules/m/index.js", "function m() {}\n"),
    ] {
        write(&root, path, text);
    }
    let watch = WatchSignals::synthetic_for_tests(root.clone());
    let mut fixture = Fixture {
        _temp: temp,
        root,
        watch,
    };
    fixture.compare();
    fixture
}

impl Fixture {
    fn unindexed(&self) -> Unindexed {
        let options = IndexOptions::new(self.root.clone());
        let capture = Capture::admit(&options, &CancelFlag::default(), &|_| {}).unwrap();
        Unindexed::of(&capture, &self.root)
    }

    /// A complete comparison that covers every change reported so far.
    fn compare(&mut self) {
        let batch = self.watch.drain();
        let unindexed = self.unindexed();
        assert!(self.watch.acknowledge(&batch));
        self.watch.ignore_unindexed(unindexed, batch.generation);
        assert!(self.on());
    }

    fn on(&self) -> bool {
        self.watch.filter.get().is_some()
    }

    fn event(&self, kind: EventKind, paths: &[&str]) -> Event {
        paths.iter().fold(Event::new(kind), |event, path| {
            event.add_path(self.root.join(path))
        })
    }

    /// Whether the change counts.
    fn counts(&self, kind: EventKind, paths: &[&str]) -> bool {
        let generation = self.watch.generation_handle();
        let before = generation.load(Ordering::SeqCst);
        self.watch.submit_event(Ok(self.event(kind, paths)));
        generation.load(Ordering::SeqCst) > before
    }
}

#[test]
fn changes_in_left_out_folders_do_not_count() {
    let f = fixture();
    // An unfinished download in a cache, then its final name.
    write(&f.root, "cache/new.tmp", "x");
    assert!(!f.counts(CREATE, &["cache/new.tmp"]));
    assert!(!f.counts(EDIT, &["cache/new.tmp"]));
    fs::rename(f.root.join("cache/new.tmp"), f.root.join("cache/new.js")).unwrap();
    assert!(!f.counts(RENAME_BOTH, &["cache/new.tmp", "cache/new.js"]));
    assert!(!f.counts(RENAME, &["cache/new.tmp"]), "one end at a time");
    assert!(!f.counts(RENAME, &["cache/new.js"]), "one end at a time");
    fs::remove_file(f.root.join("cache/new.js")).unwrap();
    assert!(!f.counts(REMOVE, &["cache/new.js"]));
    for path in [
        "cache/deep/entry.js",
        ".next/trace",
        "node_modules/m/index.js",
    ] {
        for kind in [EDIT, TOUCH, WRITTEN] {
            assert!(!f.counts(kind, &[path]), "{kind:?} {path}");
        }
    }
    assert!(f.on());
}

#[test]
fn a_change_that_may_matter_counts() {
    let f = fixture();
    write(&f.root, "src/new.csv", "1\n");
    for (kind, paths) in [
        (EDIT, &["src/a.ts"][..]),
        (TOUCH, &["package.json"]),
        (EDIT, &["cache/deep/entry.js", "src/a.ts"]),
        // An ignored file, but in a folder the comparison walked.
        (EDIT, &["run.log"]),
        // New, removed and renamed files and folders outside the left-out ones.
        (CREATE, &["src/new.csv"]),
        (REMOVE, &["src/gone.csv"]),
        (RENAME, &["src/data.csv"]),
        (RENAME_BOTH, &["cache/deep/entry.js", "src/data.csv"]),
        // Left-out folders themselves.
        (REMOVE, &["cache"]),
        (RENAME, &["cache"]),
        (TOUCH, &["cache"]),
        // A path that no longer exists, so nobody knows what it was.
        (EDIT, &["src/gone.csv"]),
        // Outside the checkout.
        (EDIT, &["../elsewhere"]),
    ] {
        assert!(f.counts(kind, paths), "{kind:?} {paths:?}");
        assert!(f.on(), "{kind:?} {paths:?}");
    }
}

/// A folder created since the comparison counts itself. Its contents count unless the same rules
/// leave it out and the comparison walked its parent.
#[test]
fn a_new_folder_is_judged_by_the_same_rules() {
    let mut f = fixture();
    write(&f.root, ".gitignore", "cache/\n!.storybook\n");
    assert!(f.counts(EDIT, &[".gitignore"]));
    f.compare();
    for (folder, left_out) in [
        (".cache", true),
        ("src/cache", true),
        (".storybook", false),
        ("lib", false),
        // Nobody read the rules in its parent yet.
        ("lib/cache", false),
    ] {
        let file = format!("{folder}/deep/new.js");
        write(&f.root, &file, "function n() {}\n");
        assert!(f.counts(EventKind::Create(CreateKind::Folder), &[folder]));
        for kind in [CREATE, EDIT, RENAME] {
            assert_eq!(!f.counts(kind, &[&file]), left_out, "{kind:?} {file}");
        }
        assert!(f.on(), "{folder}");
    }

    // One that took the place of a left-out folder is left out too.
    fs::rename(f.root.join("cache"), f.root.join("old")).unwrap();
    write(&f.root, "cache/deep/entry.js", "function other() {}\n");
    assert!(!f.counts(EDIT, &["cache/deep/entry.js"]));
    // One that took the place of a walked folder may bring rules of its own.
    fs::rename(f.root.join("src"), f.root.join("old/src")).unwrap();
    write(&f.root, "src/cache/x", "1");
    assert!(f.counts(EDIT, &["src/cache/x"]));
    // A walked folder under a name that is left out.
    f.compare();
    fs::rename(f.root.join("lib"), f.root.join(".lib")).unwrap();
    assert!(f.counts(EDIT, &[".lib/deep/new.js"]));
}

/// A checkout opened through a link, as `/tmp` and `/var` are on macOS. Events name the
/// resolved path there.
#[test]
fn a_checkout_opened_through_a_link_drops_both_spellings() {
    let (mut f, base) = linked_fixture("real");
    for root in ["link/checkout", "real/checkout"] {
        f.root = base.join(root);
        write(&f.root, ".cache/new.js", "function n() {}\n");
        assert!(!f.counts(EDIT, &["cache/deep/entry.js"]), "{root}");
        assert!(!f.counts(CREATE, &[".cache/new.js"]), "{root}");
        assert!(f.counts(EDIT, &["src/a.ts"]), "{root}");
        assert!(f.on(), "{root}");
        assert!(f.counts(EDIT, &[".gitignore"]), "{root}");
        assert!(!f.on(), "{root}");
        f.root = base.join("link/checkout");
        f.compare();
    }
}

/// A checkout at `real/checkout` below the folder this returns, opened through a link to `real`.
fn linked_fixture(real: &str) -> (Fixture, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    fs::create_dir_all(base.join(real).join("checkout")).unwrap();
    std::os::unix::fs::symlink(base.join(real), base.join("link")).unwrap();
    (fixture_at(temp, base.join("link/checkout")), base)
}

/// The resolved root is in a folder whose name is always excluded. It isn't in the checkout.
#[test]
fn a_rules_file_wakes_the_worker_through_a_link_to_an_excluded_name() {
    let (mut f, base) = linked_fixture("target");
    write(&f.root, ".trellis/rules.toml", "version = 1\n");
    write(&f.root, "cache/app/.trellis/rules.toml", "version = 1\n");
    let woken = Arc::new(AtomicUsize::new(0));
    let count = woken.clone();
    let waker: Waker = Arc::new(move || {
        count.fetch_add(1, Ordering::AcqRel);
    });
    f.watch.set_waker(waker);
    f.root = base.join("target/checkout");
    for (at, path) in [".trellis/rules.toml", "cache/app/.trellis/rules.toml"]
        .into_iter()
        .enumerate()
    {
        assert!(!f.counts(EDIT, &[path]), "{path}");
        assert_eq!(woken.load(Ordering::Acquire), at + 1, "{path}");
    }
    assert!(!f.counts(EDIT, &["cache/deep/entry.js"]));
    assert_eq!(woken.load(Ordering::Acquire), 2, "not a rules file");
}

/// The old rules don't hold for another folder in the checkout's place, with or without the
/// event that says so.
#[test]
fn another_folder_in_the_place_of_a_linked_checkout_counts() {
    let (mut f, base) = linked_fixture("real");
    let moved = Event::new(RENAME).add_path(base.join("real"));
    f.watch.submit_event(Ok(moved));
    assert!(!f.on(), "a rename above the resolved root");

    f.compare();
    assert!(!f.counts(EDIT, &["cache/deep/entry.js"]));
    fs::rename(base.join("real"), base.join("old")).unwrap();
    write(
        &base,
        "real/checkout/cache/deep/entry.js",
        "function e() {}\n",
    );
    for root in ["link/checkout", "real/checkout"] {
        f.root = base.join(root);
        assert!(f.counts(EDIT, &["cache/deep/entry.js"]), "{root}");
    }

    // The link leads elsewhere, and the old folder is still there.
    let (mut f, base) = linked_fixture("real");
    fs::create_dir_all(base.join("other/checkout")).unwrap();
    fs::remove_file(base.join("link")).unwrap();
    std::os::unix::fs::symlink(base.join("other"), base.join("link")).unwrap();
    f.root = base.join("real/checkout");
    assert!(f.counts(EDIT, &["cache/deep/entry.js"]), "another target");
}

#[test]
fn symbolic_links_count() {
    let f = fixture();
    let link = std::os::unix::fs::symlink::<PathBuf, PathBuf>;
    link(f.root.join("src"), f.root.join("cache/linked")).unwrap();
    assert!(f.counts(CREATE, &["cache/linked"]));
    assert!(f.counts(EDIT, &["cache/linked/a.ts"]));
}

/// A left-out folder, and the folders above it, count under any spelling but their own. An
/// ignore file does under any.
#[test]
fn a_spelling_that_is_not_the_one_on_disk_counts() {
    let mut f = fixture();
    assert!(f.counts(EDIT, &["Cache/deep/entry.js"]));
    // Below a left-out folder the spelling doesn't matter: the walk never gets there.
    assert!(!f.counts(EDIT, &["cache/Deep/entry.js"]));
    // A new folder whose name a rule covers only in the spelling of the event.
    write(&f.root, "src/CACHE/x.js", "function x() {}\n");
    assert!(f.counts(EDIT, &["src/cache/x.js"]));
    f.compare();
    // The same folder once it is walked, and a left-out folder in a walked one.
    assert!(f.counts(EDIT, &["src/cache/x.js"]));
    write(&f.root, "src/.cache/x.js", "function x() {}\n");
    assert!(!f.counts(EDIT, &["src/.cache/x.js"]));
    assert!(f.counts(EDIT, &["Src/.cache/x.js"]));
    assert!(f.on());
    write(&f.root, "src/.GitIgnore", "");
    assert!(f.counts(EDIT, &["src/.GitIgnore"]));
    assert!(!f.on());
}

/// The rules of a nested ignore file go with its folder, without an event of their own.
#[test]
fn removing_or_renaming_a_walked_folder_switches_the_filter_off() {
    let mut f = fixture();
    for kind in [REMOVE, RENAME] {
        assert!(f.counts(kind, &["src/a.ts"]), "a file");
        assert!(f.on());
        assert!(f.counts(kind, &["src"]));
        assert!(!f.on(), "{kind:?}");
        f.compare();
    }
    // A rename that changes only the case. The event names the new spelling.
    fs::rename(f.root.join("src"), f.root.join("Src")).unwrap();
    assert!(f.counts(RENAME, &["Src"]));
    assert!(!f.on(), "another spelling");
}

#[test]
fn an_ignore_file_outside_left_out_folders_switches_the_filter_off() {
    let mut f = fixture();
    assert!(!f.counts(EDIT, &["cache/.gitignore"]));
    assert!(f.on(), "its rules never applied");

    write(&f.root, ".gitignore", "*.log\n");
    assert!(f.counts(EDIT, &[".gitignore"]));
    assert!(!f.on());
    assert!(f.counts(EDIT, &["cache/deep/entry.js"]));
    assert!(!f.counts(EDIT, &["node_modules/m/index.js"]), "never");

    // The next comparison walks into the folder, whose own rules apply from now on.
    f.compare();
    assert!(f.counts(EDIT, &["cache/.gitignore"]));
    assert!(!f.on());
}

#[test]
fn lost_events_and_watcher_errors_switch_the_filter_off() {
    let mut f = fixture();
    f.watch
        .submit_event(Ok(Event::new(EventKind::Other).set_flag(Flag::Rescan)));
    assert!(!f.on(), "a rescan");

    f.compare();
    while f.on() {
        assert!(f.counts(EDIT, &["src/a.ts"]));
    }
    assert!(
        f.watch.overflow.load(Ordering::SeqCst),
        "only the overflow switched it off"
    );

    crate::testing::wait_until("every queued change is covered", || {
        let batch = f.watch.drain();
        f.watch.acknowledge(&batch)
    });
    f.compare();
    let error = |path: &str| Err(notify::Error::generic("lost").add_path(f.root.join(path)));
    f.watch.submit_event(error("node_modules/m"));
    assert!(f.on(), "an error that doesn't count");
    f.watch.submit_event(error("src"));
    assert!(!f.on());
    // Trellis has stopped watching: a later comparison doesn't switch it on again.
    let batch = f.watch.drain();
    assert!(f.watch.acknowledge(&batch));
    f.watch.ignore_unindexed(f.unindexed(), batch.generation);
    assert!(!f.on());
}

/// Errors keep #1387's rule. If the folder is no longer ignored later, nothing watches it.
#[test]
fn a_read_error_in_an_ignored_folder_still_degrades_the_watcher() {
    let mut f = fixture();
    assert!(!f.counts(EDIT, &["cache/deep/entry.js"]), "changes don't");
    let root = f.root.clone();
    let denied = move |path: &str| {
        let kind = notify::ErrorKind::Io(std::io::ErrorKind::PermissionDenied.into());
        Err(notify::Error::new(kind).add_path(root.join(path)))
    };
    f.watch.submit_event(denied("node_modules/m"));
    f.watch.drain();
    assert!(!f.watch.degraded, "always excluded");
    f.watch.submit_event(denied("cache/deep"));
    f.watch.drain();
    assert!(f.watch.degraded);
}

/// A drain that sees a new generation also sees the change behind it, so an attempt that this
/// stops can say why. The change is held between the two steps; the drain waits for it.
#[test]
fn an_attempt_knows_the_change_that_stops_it() {
    let mut f = fixture();
    let start = f.watch.drain().generation;
    f.watch.begin_attempt(start);
    let backstop = crate::testing::HANG_BACKSTOP;
    let (paused_tx, paused) = std::sync::mpsc::channel();
    let (resume_tx, resume) = std::sync::mpsc::channel::<()>();
    let callback = Arc::clone(&f.watch.callback);
    let event = Ok(f.event(EDIT, &["src/a.ts"]));
    let delivering = std::thread::spawn(move || {
        super::super::PAUSE_ACCEPT.set(Some(Box::new(move || {
            paused_tx.send(()).unwrap();
            let _ = resume.recv();
        })));
        callback(event);
    });
    paused.recv_timeout(backstop).expect("never counted");

    // The drain either waits for the callback, or has already returned.
    let (drained_tx, drained) = std::sync::mpsc::channel();
    let waiting_tx = drained_tx.clone();
    *f.watch.ingress_waiting.lock().unwrap() = Some(Box::new(move || {
        let _ = waiting_tx.send(());
    }));
    let draining = std::thread::spawn(move || {
        let batch = f.watch.drain();
        let _ = drained_tx.send(());
        (f, batch.generation)
    });
    drained.recv_timeout(backstop).expect("the drain hangs");
    resume_tx.send(()).unwrap();
    delivering.join().unwrap();
    let (f, generation) = draining.join().unwrap();
    assert!(generation > start, "the change didn't count");
    assert!(f.watch.stopped_by(&f.unindexed()).is_some());
}

/// A change between the comparison and the installation, or between judging an event and
/// counting it, is never dropped by rules that no longer hold.
#[test]
fn a_change_that_races_the_filter_counts() {
    let mut f = fixture();
    assert!(f.counts(EDIT, &["src/a.ts"]));
    let batch = f.watch.drain();
    let unindexed = f.unindexed();
    f.watch.filter.set(None);
    assert!(f.watch.acknowledge(&batch));
    assert!(f.counts(EDIT, &[".gitignore"]));
    f.watch.ignore_unindexed(unindexed, batch.generation);
    assert!(!f.on(), "the ignore file changed after the comparison");

    f.compare();
    let judged = |f: &Fixture, path: &str| {
        let event = Ok(f.event(EDIT, &[path]));
        judge(
            &f.watch.filter,
            &event,
            &f.root,
            f.watch.executable.as_deref(),
        )
    };
    let dropped = judged(&f, "cache/deep/entry.js");
    assert_eq!(dropped.settle(&f.watch.filter), Ingress::Drop);
    let dropped = judged(&f, "cache/deep/entry.js");
    assert!(f.counts(EDIT, &[".gitignore"]));
    assert_eq!(dropped.settle(&f.watch.filter), Ingress::Capture);

    // Judged while the filter was off, counted after it was switched on.
    let counted = judged(&f, ".gitignore");
    f.compare();
    assert_eq!(counted.settle(&f.watch.filter), Ingress::Capture);
    assert!(!f.on());
}

#[test]
fn the_running_program_counts_in_a_left_out_folder() {
    let mut f = fixture();
    write(&f.root, "cache/bin/trellis", "program");
    write(&f.root, "cache/bin/other", "program");
    f.watch.executable = Some(f.root.join("cache/bin/trellis"));
    assert!(!f.counts(EDIT, &["cache/bin/other"]));
    assert!(f.counts(EDIT, &["cache/bin/trellis"]));
    fs::rename(f.root.join("cache/bin"), f.root.join("cache/old")).unwrap();
    assert!(
        f.counts(RENAME, &["cache/bin"]),
        "it may have been the program"
    );
}

#[test]
fn a_rules_file_in_a_left_out_folder_still_wakes_the_worker() {
    let f = fixture();
    write(&f.root, "cache/app/.trellis/rules.toml", "version = 1\n");
    let woken = Arc::new(AtomicUsize::new(0));
    let count = woken.clone();
    let waker: Waker = Arc::new(move || {
        count.fetch_add(1, Ordering::AcqRel);
    });
    f.watch.set_waker(waker);
    assert!(!f.counts(EDIT, &["cache/app/.trellis/rules.toml"]));
    assert_eq!(woken.load(Ordering::Acquire), 1);
    assert!(!f.counts(EDIT, &["cache/app/other.toml"]));
    assert_eq!(woken.load(Ordering::Acquire), 1);
    // Gone with its folder, which layout rules alone can no longer judge.
    fs::remove_dir_all(f.root.join("cache/app/.trellis")).unwrap();
    assert!(!f.counts(REMOVE, &["cache/app/.trellis/rules.toml"]));
    assert_eq!(woken.load(Ordering::Acquire), 2);
}

/// The telemetry names what stopped an attempt, also while the filter is off.
#[test]
fn the_first_change_of_an_attempt_is_named_without_its_path() {
    let mut f = fixture();
    let unindexed = f.unindexed();
    write(&f.root, "src/new.csv", "1\n");
    for (kind, path, what, how) in [
        (EDIT, "src/a.ts", "source", "edited"),
        (CREATE, "package.json", "input", "created"),
        (EDIT, ".gitignore", "ignore_file", "edited"),
        (CREATE, "cache/deep/entry.js", "left_out_folder", "created"),
        (TOUCH, "run.log", "other", "edited"),
        (REMOVE, "src/gone.csv", "other", "removed"),
        (RENAME, "cache", "other", "renamed"),
    ] {
        f.watch.filter.set(None);
        assert!(f.counts(EDIT, &["src/a.ts"]));
        let batch = f.watch.drain();
        f.watch.begin_attempt(batch.generation);
        assert_eq!(f.watch.stopped_by(&unindexed), None);
        assert!(f.counts(kind, &[path]));
        assert!(f.counts(EDIT, &["package.json"]), "a second change");
        f.watch.drain();
        assert_eq!(
            f.watch.stopped_by(&unindexed),
            Some(ChangeKind { what, how }),
            "{kind:?} {path}"
        );
    }
}
