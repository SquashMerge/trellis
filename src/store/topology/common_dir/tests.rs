use super::*;
use std::{
    cell::RefCell,
    os::unix::fs::{PermissionsExt, symlink},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

fn user() -> u32 {
    super::super::owner()
}

/// The lookup without Git, as this user and with no variable set.
fn read(root: &Path) -> Option<PathBuf> {
    super::read(root, user(), |_| false)
}

fn command(dir: &Path) -> Command {
    let mut git = Command::new("git");
    git.arg("-C")
        .arg(dir)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .stderr(Stdio::null());
    git
}

fn git(dir: &Path, args: &[&str]) {
    let output = command(dir).args(args).output().unwrap();
    assert!(output.status.success(), "git {args:?}");
}

/// What Git itself says, as the lookup through Git asks it.
fn by_git(root: &Path) -> Option<PathBuf> {
    let output = command(root)
        .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .output()
        .unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    output
        .status
        .success()
        .then(|| fs::canonicalize(text.trim_end_matches('\n')).unwrap())
}

fn repository(at: &Path) -> PathBuf {
    fs::create_dir_all(at).unwrap();
    git(at, &["init", "-q"]);
    let identity = ["-c", "user.name=a", "-c", "user.email=a@example.invalid"];
    let commit = ["commit", "-q", "--allow-empty", "-m", "x"];
    git(at, &[&identity[..], &commit].concat());
    fs::canonicalize(at).unwrap()
}

/// A linked worktree beside the repository, and its Git directory.
fn linked(main: &Path) -> (PathBuf, PathBuf) {
    let at = main.with_extension("linked");
    git(
        main,
        &["worktree", "add", "-q", "--detach", at.to_str().unwrap()],
    );
    let own = main.join(".git/worktrees").join(at.file_name().unwrap());
    (at, own)
}

/// The usual kinds of checkouts are answered without Git, and as Git answers.
#[test]
fn an_ordinary_checkout_needs_no_git() {
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let main = repository(&base.join("main"));
    let (worktree, own) = linked(&main);
    let common = main.join(".git");
    assert_eq!(read(&main), Some(common.clone()));
    assert_eq!(read(&worktree), Some(common.clone()));
    // Git still answers in a worktree that was moved by hand.
    let moved = base.join("moved");
    fs::rename(&worktree, &moved).unwrap();
    assert_eq!(read(&moved), Some(common.clone()));
    assert_eq!(by_git(&moved), Some(common));
    fs::remove_dir_all(own).unwrap();
    assert_eq!((read(&moved), by_git(&moved)), (None, None));

    let outer = repository(&base.join("outer"));
    let add = ["submodule", "--quiet", "add", main.to_str().unwrap(), "sub"];
    git(
        &outer,
        &[&["-c", "protocol.file.allow=always"][..], &add].concat(),
    );
    let separate = base.join("separate");
    let store = base.join("store.git");
    let init = ["init", "-q", "--separate-git-dir", store.to_str().unwrap()];
    git(&base, &[&init[..], &[separate.to_str().unwrap()]].concat());
    for (root, common) in [
        (outer.join("sub"), outer.join(".git/modules/sub")),
        (separate, store),
    ] {
        assert_eq!(read(&root), Some(common.clone()));
        assert_eq!(by_git(&root), Some(common));
    }
}

/// Whatever is in the files that Git reads, the answer is Git's or is left to Git.
#[test]
fn an_unusual_checkout_is_left_to_git_or_answered_alike() {
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let other = repository(&base.join("other"));
    let mut count = 0;
    let mut fresh = || {
        count += 1;
        repository(&base.join(format!("r{count}")))
    };
    let check = |root: &Path, without_git: bool, case: &str| {
        let found = read(root);
        assert_eq!(found.is_some(), without_git, "{case}");
        if without_git {
            assert_eq!(found, by_git(root), "{case}");
        }
    };
    let hash = "a".repeat(40);
    for (head, without_git) in [
        ("ref: refs/heads/none\n", true),
        ("ref:refs/heads/x", true),
        (&*hash, true),
        (&*format!("{hash}rest"), true),
        (&*format!("{hash}{}", "x".repeat(5000)), true),
        ("ref: \t\r\nrefs/heads/x", true),
        ("ref:\u{c}refs/heads/x", false),
        (&*format!("ref:{}refs/heads/x", " ".repeat(260)), false),
        (&hash[1..], false),
        ("ref: elsewhere\n", false),
        ("", false),
    ] {
        let root = fresh();
        fs::write(root.join(".git/HEAD"), head).unwrap();
        check(&root, without_git, head);
        // Git refuses the others: none is left to it for nothing.
        assert_eq!(by_git(&root).is_some(), without_git, "{head}");
    }
    for (target, without_git) in [("refs/heads/main", true), ("HEAD2", false)] {
        let root = fresh();
        fs::rename(root.join(".git/HEAD"), root.join(".git/HEAD2")).unwrap();
        symlink(target, root.join(".git/HEAD")).unwrap();
        check(&root, without_git, target);
    }
    let elsewhere = format!("{}\n", other.join(".git").display());
    for (text, without_git) in [
        ("../..", true),
        ("../..\r\n", true),
        (&*elsewhere, true),
        ("../..  \n", false),
        ("../..\nx\n", false),
        ("../../missing\n", false),
        ("\n", false),
        ("", false),
    ] {
        let (root, own) = linked(&fresh());
        fs::write(own.join("commondir"), text).unwrap();
        check(&root, without_git, text);
        assert_eq!(by_git(&root).is_some(), without_git, "{text:?}");
    }
    let (root, own) = linked(&fresh());
    fs::remove_file(own.join("commondir")).unwrap();
    check(&root, false, "a worktree without commondir");
    let root = fresh();
    fs::write(root.join(".git/commondir"), &elsewhere).unwrap();
    check(&root, true, "commondir in the main Git directory");
    // Git follows `sub` before the `..`, and refuses a path through a missing directory.
    let (root, target) = (fresh(), fresh());
    for at in [&root, &target] {
        fs::rename(at.join(".git"), at.join("store")).unwrap();
    }
    fs::create_dir(target.join("inside")).unwrap();
    symlink(target.join("inside"), root.join("sub")).unwrap();
    for (pointer, by_git_is) in [
        ("sub/../store", Some(target.join("store"))),
        ("nope/../store", None),
    ] {
        fs::write(root.join(".git"), format!("gitdir: {pointer}\n")).unwrap();
        check(&root, false, pointer);
        assert_eq!(by_git(&root), by_git_is, "{pointer}");
    }
    let root = fresh();
    symlink("missing", root.join(".git/commondir")).unwrap();
    check(&root, false, "a commondir link to nothing");
    assert_eq!(by_git(&root), None);
    let (root, own) = linked(&fresh());
    fs::write(own.join("commondir"), format!("../..{}", "\n".repeat(5000))).unwrap();
    check(&root, false, "a long commondir");
    // Git would wait for a writer, so it isn't asked here.
    let root = fresh();
    let pipe = CString::new(root.join(".git/commondir").as_os_str().as_bytes()).unwrap();
    // SAFETY: `pipe` is a NUL-terminated C string that outlives the call.
    assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
    check(&root, false, "a pipe as commondir");
    for name in ["objects", "refs"] {
        let root = fresh();
        let path = root.join(".git").join(name);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        // Root can search every directory.
        check(&root, user() == 0, name);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        fs::remove_dir_all(&path).unwrap();
        check(&root, false, name);
    }
    // Git takes the repository around an empty `.git` directory.
    let inner = fresh().join("inner");
    fs::create_dir_all(inner.join(".git")).unwrap();
    check(&inner, false, "an empty .git directory");
    assert!(by_git(&inner).is_some());
}

/// Git compares the owner with the user, and `safe.directory` can allow another one.
#[test]
fn another_owner_is_left_to_git() {
    let temp = tempfile::tempdir().unwrap();
    let main = repository(&temp.path().join("main"));
    assert!(read(&main).is_some());
    // The root, `.git` and the Git directory have one owner here, so this changes all three at
    // once; a test can't give one of them to somebody else.
    assert_eq!(super::read(&main, user() + 1, |_| false), None);
}

/// Git looks for the objects where the variable says, so it may refuse this directory.
#[test]
fn a_moved_object_directory_is_left_to_git() {
    let temp = tempfile::tempdir().unwrap();
    let main = repository(&temp.path().join("main"));
    let moved = |name: &str| name == "GIT_OBJECT_DIRECTORY";
    assert!(read(&main).is_some());
    assert_eq!(super::read(&main, user(), moved), None);
}

/// A root without `.git` when it was discovered stays no checkout, also after a `git init`.
#[test]
fn a_root_discovered_without_git_stays_no_checkout() {
    let temp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let identity = super::super::WorkspaceIdentity::discover(Some(&root), &root).unwrap();
    git(&root, &["init", "-q"]);
    assert!(read(&root).is_some());
    let error = identity.git_common_dir().unwrap_err().to_string();
    assert!(error.contains("not_checkout"), "{error}");
}

/// A caller's deadline that passes during the lookup makes it `unavailable`, also without Git.
#[test]
fn a_lookup_that_ends_after_its_deadline_is_unavailable() {
    let temp = tempfile::tempdir().unwrap();
    let main = repository(&temp.path().join("main"));
    let identity = super::super::WorkspaceIdentity::discover(Some(&main), &main).unwrap();
    let start = Instant::now();
    let by = start + Duration::from_secs(1);
    // The clock stands at `start` when the lookup begins, and at `end` when it is done.
    let lookup = |end: Instant| {
        let times = RefCell::new(vec![end, start]);
        let found = identity.read_git_common_dir_by(Some(by), || times.borrow_mut().pop().unwrap());
        assert!(times.borrow().is_empty(), "the clock wasn't read again");
        found
    };
    let found = lookup(by - Duration::from_nanos(1)).unwrap();
    assert_eq!(found, Some(main.join(".git")));
    let error = lookup(by).unwrap_err().to_string();
    assert!(error.contains("unavailable: "), "{error}");
}
