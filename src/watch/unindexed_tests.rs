//! #2099: which changes ingress drops after a comparison, and when it stops dropping them.
use super::super::{Ingress, Waker, WatchSignals};
use super::*;
use crate::{indexer::IndexOptions, model::CancelFlag};
use notify::event::{CreateKind, DataChange, Flag, MetadataKind, RemoveKind, RenameMode};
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
fn changes_in_left_out_folders_and_to_unindexed_files_do_not_count() {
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
        "run.log",
        "src/data.csv",
    ] {
        for kind in [EDIT, TOUCH, WRITTEN] {
            assert!(!f.counts(kind, &[path]), "{kind:?} {path}");
        }
    }
    assert!(f.on());
}

#[test]
fn a_change_that_may_matter_counts() {
    let mut f = fixture();
    write(&f.root, "src/new.csv", "1\n");
    for (kind, paths) in [
        (EDIT, &["src/a.ts"][..]),
        (TOUCH, &["package.json"]),
        (EDIT, &["run.log", "src/a.ts"]),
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

    // A folder the comparison hasn't seen, although a rule covers its name.
    f.compare();
    write(&f.root, "src/cache/x", "1");
    assert!(f.counts(EDIT, &["src/cache/x"]));
    // One that took the place of a left-out folder, and one of a walked folder.
    fs::rename(f.root.join("cache"), f.root.join("old")).unwrap();
    write(&f.root, "cache/deep/entry.js", "function other() {}\n");
    assert!(f.counts(EDIT, &["cache/deep/entry.js"]));
    fs::rename(f.root.join("src"), f.root.join("old/src")).unwrap();
    write(&f.root, "src/data.csv", "2\n");
    assert!(f.counts(EDIT, &["src/data.csv"]));
}

#[test]
fn symbolic_links_count() {
    let f = fixture();
    let link = std::os::unix::fs::symlink::<PathBuf, PathBuf>;
    link(f.root.join("src"), f.root.join("cache/linked")).unwrap();
    link(f.root.join("run.log"), f.root.join("src/link.csv")).unwrap();
    assert!(f.counts(CREATE, &["cache/linked"]));
    assert!(f.counts(EDIT, &["cache/linked/a.ts"]));
    assert!(f.counts(EDIT, &["src/link.csv"]));
}

/// A file system that ignores case opens these under the names Trellis looks for.
#[test]
fn names_of_sources_and_inputs_count_in_any_case() {
    let f = fixture();
    for name in [
        "src/Other.TS",
        "Package.JSON",
        "src/TsConfig.App.json",
        "src/Cargo.TOML",
    ] {
        write(&f.root, name, "");
        assert!(f.counts(EDIT, &[name]), "{name}");
        assert!(f.on(), "{name}");
    }
    // Neither is the spelling of a left-out folder.
    assert!(f.counts(EDIT, &["Cache/deep/entry.js"]));
    write(&f.root, "src/.GitIgnore", "");
    assert!(f.counts(EDIT, &["src/.GitIgnore"]));
    assert!(!f.on());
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
    assert!(f.counts(EDIT, &["run.log"]));

    // The next comparison walks into the folder, whose own rules apply from now on.
    f.compare();
    assert!(f.counts(EDIT, &["cache/.gitignore"]));
    assert!(!f.on());
    f.compare();
    assert!(!f.counts(EDIT, &["run.log"]));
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
    // A degraded watcher reports nothing the filter could drop.
    let batch = f.watch.drain();
    assert!(f.watch.acknowledge(&batch));
    f.watch.ignore_unindexed(f.unindexed(), batch.generation);
    assert!(!f.on());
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
        (
            judge(
                &f.watch.filter,
                &event,
                &f.root,
                f.watch.executable.as_deref(),
            ),
            event,
        )
    };
    let (dropped, event) = judged(&f, "run.log");
    assert_eq!(dropped.settle(&f.watch.filter, &event), Ingress::Drop);
    let (dropped, event) = judged(&f, "run.log");
    assert!(f.counts(EDIT, &[".gitignore"]));
    assert_eq!(dropped.settle(&f.watch.filter, &event), Ingress::Capture);

    // Judged while the filter was off, counted after it was switched on.
    let (counted, event) = judged(&f, ".gitignore");
    f.compare();
    assert_eq!(counted.settle(&f.watch.filter, &event), Ingress::Capture);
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
        (TOUCH, "run.log", "unindexed_file", "edited"),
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
