//! What the child process can't show: limits, and changes to the checkout during a read.
use super::*;
use crate::testing::{git, git_input};
use std::os::unix::fs::symlink;

/// A repository whose HEAD has these files.
fn commit(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q"]);
    for (path, text) in files {
        write(dir.path(), path, text);
    }
    git(dir.path(), &["add", "-A"]);
    git(dir.path(), &["commit", "-qm", "files"]);
    dir
}
fn write(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}
fn read(root: &Path, limits: Limits) -> R<Vec<Change>> {
    let mut checkout = open(root, None)?;
    checkout.limits = limits;
    let head = checkout.repo.head_id().unwrap().detach();
    changes(&checkout, head)
}
/// The changes as `status previous path`.
fn listed(changes: R<Vec<Change>>) -> Vec<String> {
    let line = |change: Change| {
        let previous = change
            .previous
            .as_ref()
            .map_or("-".into(), |p| p.to_string());
        format!("{:?} {previous} {}", change.status(), change.path)
    };
    changes.unwrap().into_iter().map(line).collect()
}
fn reason<T>(result: R<T>) -> GitReason {
    result.err().expect("an unavailable read")
}
/// Do this once, at the first `point` that a read on this thread reaches.
fn at(point: &'static str, change: impl FnOnce() + 'static) {
    let mut change = Some(change);
    PAUSE.set(Some(Box::new(move |reached| {
        if reached == point
            && let Some(change) = change.take()
        {
            change();
        }
    })));
}

/// Automatic line endings depend on the staged file. It is only loaded within the limit, and
/// without it there is no answer.
#[test]
fn a_staged_file_that_line_endings_need_is_bounded_and_required() {
    let dir = commit(&[("a.txt", "one\n")]);
    let root = dir.path();
    let large = git_input(
        root,
        &["hash-object", "-w", "--stdin"],
        &"large\n".repeat(50),
    );
    let entry = format!("100644,{large},a.txt");
    git(root, &["update-index", "--cacheinfo", &entry]);
    git(root, &["config", "core.autocrlf", "true"]);
    write(root, "a.txt", "one\r\n");
    assert!(read(root, LIMITS).unwrap().is_empty());
    let limits = Limits {
        file: 100,
        ..LIMITS
    };
    assert_eq!(reason(read(root, limits)), GitReason::Unreadable);
    let object = root
        .join(".git/objects")
        .join(&large[..2])
        .join(&large[2..]);
    fs::remove_file(object).unwrap();
    assert_eq!(reason(read(root, LIMITS)), GitReason::InvalidRepository);
}

/// A file that grows while it is read gives no answer about its first part, loaded or streamed.
#[test]
fn a_file_that_grows_during_the_read_is_a_changed_checkout() {
    for file in [LIMITS.file, 2] {
        let dir = commit(&[("a.txt", "one\n")]);
        write(dir.path(), "a.txt", "two\n");
        let path = dir.path().join("a.txt");
        at("opened", move || fs::write(path, "two\nthree\n").unwrap());
        let limits = Limits { file, ..LIMITS };
        assert_eq!(reason(read(dir.path(), limits)), GitReason::GitChanged);
    }
}

/// Equal files are paired by their object IDs alone, the same file name first, and however many
/// there are. Only what is left is compared by content, up to a limit.
#[test]
fn equal_files_are_renames_without_a_look_at_their_content() {
    let text = "a line\n".repeat(20);
    let dir = commit(&[
        ("old/a", &text),
        ("old/b", &text),
        ("old/c", "other\nlines\nhere\n"),
    ]);
    let root = dir.path();
    fs::rename(root.join("old"), root.join("new")).unwrap();
    let exact = [
        "Renamed old/a new/a",
        "Renamed old/b new/b",
        "Renamed old/c new/c",
    ];
    PIECES.set(0);
    assert_eq!(listed(read(root, LIMITS)), exact);
    assert_eq!(PIECES.get(), 0);

    write(root, "new/c", "other\nlines\nhere\ntoo\n");
    let none = Limits { pairs: 0, ..LIMITS };
    let cut_off = [&exact[..2], &["Added - new/c", "Deleted - old/c"]].concat();
    assert_eq!(listed(read(root, none)), cut_off);
    assert_eq!(PIECES.get(), 0);
    // One comparison is left: at the limit there is none.
    let pairs = |pairs| Limits { pairs, ..LIMITS };
    assert_eq!(listed(read(root, pairs(1))), cut_off);
    assert_eq!(PIECES.get(), 0);
    assert_eq!(listed(read(root, pairs(2))), exact);
    assert_eq!(PIECES.get(), 2);
}

/// A file over the limit is no candidate for a rename. It neither uses up the comparisons that
/// others need nor has a file read that only it could match.
#[test]
fn a_file_over_the_limit_does_not_count_as_a_rename_candidate() {
    let limits = Limits {
        file: 100,
        pairs: 2,
    };
    let line = "0123456\n";
    let (small, large) = (line.repeat(2), "x".repeat(150));
    let changed = |root: &Path, files: &[(&str, &str)]| {
        fs::remove_dir_all(root.join("old")).unwrap();
        for (path, text) in files {
            write(root, path, text);
        }
        PIECES.set(0);
        (listed(read(root, limits)), PIECES.get())
    };
    let (small_new, large_new) = (line.repeat(3), "y".repeat(80));

    let dir = commit(&[("old/a", &small), ("old/b", &large)]);
    let files = [("new/a", small_new.as_str()), ("new/b", &large_new)];
    let (changes, pieces) = changed(dir.path(), &files);
    let expected = ["Renamed old/a new/a", "Added - new/b", "Deleted - old/b"];
    assert_eq!(changes, expected);
    assert_eq!(pieces, 2);

    let dir = commit(&[("old/b", &large)]);
    let (changes, pieces) = changed(dir.path(), &files[1..]);
    assert_eq!(changes, expected[1..]);
    assert_eq!(pieces, 0);
}

/// Equal files keep their names when they move to folders in the opposite order.
#[test]
fn equal_files_are_paired_by_name_in_any_order() {
    let count = 50;
    let old = |n: usize| format!("old/{n:02}/file{n:02}");
    let new = |n: usize| format!("new/{:02}/file{n:02}", count - n);
    let paths: Vec<String> = (0..count).map(old).collect();
    let files: Vec<_> = paths.iter().map(|path| (path.as_str(), "same\n")).collect();
    let dir = commit(&files);
    fs::remove_dir_all(dir.path().join("old")).unwrap();
    for n in 0..count {
        write(dir.path(), &new(n), "same\n");
    }
    let none = Limits { pairs: 0, ..LIMITS };
    let mut expected: Vec<_> = (0..count).map(|n| (new(n), old(n))).collect();
    expected.sort();
    let line = |(new, old)| format!("Renamed {old} {new}");
    let expected: Vec<String> = expected.into_iter().map(line).collect();
    assert_eq!(listed(read(dir.path(), none)), expected);
}

/// `.gitmodules` is read within the limit, from the checkout, the index or HEAD.
#[test]
fn a_submodule_file_over_the_limit_is_unavailable() {
    let dir = commit(&[("a.txt", "one\n")]);
    let root = dir.path();
    let sub = root.join("sub");
    fs::create_dir(&sub).unwrap();
    git(&sub, &["init", "-q"]);
    git(&sub, &["commit", "-q", "--allow-empty", "-m", "sub"]);
    let modules = "[submodule \"s\"]\n\tpath = sub\n\tignore = all\n";
    write(
        root,
        ".gitmodules",
        &format!("{modules}{}", "# more\n".repeat(50)),
    );
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "sub"]);
    git(&sub, &["commit", "-q", "--allow-empty", "-m", "moved"]);
    let limits = Limits {
        file: 100,
        ..LIMITS
    };
    let deleted = ["Deleted - .gitmodules"];
    assert!(read(root, LIMITS).unwrap().is_empty());
    assert_eq!(reason(read(root, limits)), GitReason::Unreadable);
    fs::remove_file(root.join(".gitmodules")).unwrap();
    assert_eq!(listed(read(root, LIMITS)), deleted);
    assert_eq!(reason(read(root, limits)), GitReason::Unreadable);
    git(root, &["rm", "-q", "--cached", ".gitmodules"]);
    assert_eq!(listed(read(root, LIMITS)), deleted);
    assert_eq!(reason(read(root, limits)), GitReason::Unreadable);
    // A small one in the checkout counts before all of them.
    write(root, ".gitmodules", modules);
    assert_eq!(listed(read(root, limits)), ["Modified - .gitmodules"]);
}

/// A folder that becomes a link is never read through: the open folder stays the one that was
/// checked. A file that becomes a link gives no answer.
#[test]
fn a_path_that_becomes_a_link_does_not_lead_out_of_the_checkout() {
    let outside = tempfile::tempdir().unwrap();
    write(outside.path(), "a.txt", "outside\n");
    let dir = commit(&[("folder/a.txt", "one\n")]);
    write(dir.path(), "folder/a.txt", "inside\n");
    let checkout = open(dir.path(), None).unwrap();
    let mut tree = Tree::new(&checkout).unwrap();
    let (root, target) = (dir.path().to_owned(), outside.path().to_owned());
    at("read", move || {
        fs::rename(root.join("folder"), root.join("moved")).unwrap();
        symlink(target, root.join("folder")).unwrap();
    });
    let content = tree.content("folder/a.txt".into(), Kind::File);
    assert_eq!(content.unwrap(), b"inside\n");
    let mut tree = Tree::new(&checkout).unwrap();
    assert!(tree.metadata("folder/a.txt".into()).unwrap().is_none());

    let file = dir.path().join("moved/a.txt");
    let target = outside.path().join("a.txt");
    at("read", move || {
        fs::remove_file(&file).unwrap();
        symlink(target, &file).unwrap();
    });
    let content = tree.content("moved/a.txt".into(), Kind::File);
    assert_eq!(reason(content), GitReason::GitChanged);
}

/// A submodule's folder that is replaced during the read is not read in its place, also when
/// the other one is a repository.
#[test]
fn a_submodule_that_is_replaced_during_the_read_is_unavailable() {
    for (point, expected) in [
        ("submodule", GitReason::GitChanged),
        ("folder", GitReason::InvalidRepository),
    ] {
        let dir = commit(&[("a.txt", "one\n")]);
        let other = commit(&[("a.txt", "other\n")]);
        let sub = dir.path().join("sub");
        fs::create_dir(&sub).unwrap();
        git(&sub, &["init", "-q"]);
        git(&sub, &["commit", "-q", "--allow-empty", "-m", "sub"]);
        git(dir.path(), &["add", "sub"]);
        git(dir.path(), &["commit", "-qm", "sub"]);
        assert!(read(dir.path(), LIMITS).unwrap().is_empty());
        let target = other.path().to_owned();
        at(point, move || {
            fs::rename(&sub, sub.with_file_name("moved")).unwrap();
            symlink(target, &sub).unwrap();
        });
        assert_eq!(reason(read(dir.path(), LIMITS)), expected, "{point}");
    }
}

/// Without `core.symlinks`, a plain file can hold a link's text, and a real link is still read
/// as one: neither target is there to read.
#[test]
fn a_link_is_read_as_a_link_without_symlink_support() {
    let dir = commit(&[("a.txt", "one\n")]);
    let root = dir.path();
    symlink("first", root.join("link")).unwrap();
    git(root, &["add", "link"]);
    git(root, &["commit", "-qm", "link"]);
    git(root, &["config", "core.symlinks", "false"]);
    assert!(read(root, LIMITS).unwrap().is_empty());
    for real in [true, false] {
        fs::remove_file(root.join("link")).unwrap();
        if real {
            symlink("second", root.join("link")).unwrap();
        } else {
            write(root, "link", "second");
        }
        assert_eq!(listed(read(root, LIMITS)), ["Modified - link"], "{real}");
        let response = measure(root, "diff", Some("link")).unwrap();
        let WorkerResponse::Diff(Ok(diff)) = response else {
            panic!("{response:?}");
        };
        let hunks = diff.file.unwrap().hunks;
        let lines: Vec<_> = hunks[0].lines.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(lines, ["first", "second"], "{real}");
    }
}

/// A tree can hold a name that leads out of the checkout. It is refused before anything is read.
#[test]
fn a_tree_path_out_of_the_checkout_is_refused() {
    let dir = commit(&[("a.txt", "one\n")]);
    let root = dir.path();
    let inner = git(root, &["rev-parse", "HEAD^{tree}"]);
    let tree = git_input(root, &["mktree"], &format!("040000 tree {inner}\t..\n"));
    let head = git(root, &["commit-tree", "-m", "up", &tree]);
    git(root, &["update-ref", "HEAD", &head]);
    at("read", || panic!("a file was read"));
    assert_eq!(reason(read(root, LIMITS)), GitReason::UnsupportedPath);
}

/// The installer's hint: files of the index, and none when there is no repository.
#[test]
fn tracked_files_are_those_of_the_index() {
    let dir = commit(&[("a.txt", "one\n")]);
    let root = dir.path().canonicalize().unwrap();
    write(&root, "new.txt", "new\n");
    let tracked = tracked(&root).unwrap();
    assert!(tracked(&root.join("a.txt")));
    assert!(!tracked(&root.join("new.txt")));
    assert!(!tracked(Path::new("/a.txt")));
    let plain = tempfile::tempdir().unwrap();
    assert!(super::tracked(plain.path()).is_none());
}
