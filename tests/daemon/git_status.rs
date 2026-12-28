use std::{
    fs,
    path::{Path, PathBuf},
};
use trellis::git_status::{
    GitChangeKind, GitHeadKind, GitReader, GitReason, GitRequestError, GitSummary, READ_DEADLINE,
    RESPONSE_LIMIT,
};
use trellis::testing::{git, git_conflict, git_input};

struct Fixture {
    temp: tempfile::TempDir,
}
impl Fixture {
    fn new() -> Self {
        Self::with_options(&[])
    }
    /// With these options of `git init`.
    fn with_options(options: &[&str]) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let this = Self { temp };
        this.git(&[&["init", "-q"], options].concat());
        this.write("tracked.txt", "original\n");
        this.stage("tracked.txt");
        this.commit("initial");
        this
    }
    fn root(&self) -> &Path {
        self.temp.path()
    }
    fn git_dir(&self) -> PathBuf {
        self.root().join(".git")
    }
    fn git(&self, args: &[&str]) -> String {
        git(self.root(), args)
    }
    fn head(&self) -> String {
        self.git(&["rev-parse", "HEAD"])
    }
    fn config(&self, key: &str, value: &str) {
        self.git(&["config", key, value]);
    }
    /// `main` follows `origin/main`, whose remote can't be reached.
    fn track_origin(&self) {
        self.config("remote.origin.url", "https://example.invalid/never-contact");
        self.config("remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*");
        self.config("branch.main.remote", "origin");
        self.config("branch.main.merge", "refs/heads/main");
    }
    fn write(&self, path: &str, content: &str) {
        fs::write(self.root().join(path), content).unwrap();
    }
    fn stage(&self, path: &str) {
        self.git(&["add", "-f", "--", &format!(":(literal){path}")]);
    }
    fn commit(&self, message: &str) {
        self.git(&["commit", "-q", "-m", message]);
    }
}
fn reader() -> GitReader {
    GitReader::new(PathBuf::from(env!("CARGO_BIN_EXE_trellis")))
}
fn available(
    summary: GitSummary,
) -> (
    trellis::git_status::GitHead,
    Option<trellis::git_status::GitUpstream>,
) {
    match summary {
        GitSummary::Available { head, upstream, .. } => (head, upstream),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn branch_tracking_uses_local_remote_ref_and_detects_missing_tracking() {
    let f = Fixture::new();
    let base = f.head();
    f.git(&["update-ref", "refs/remotes/origin/main", &base]);
    f.track_origin();
    f.write("tracked.txt", "local commit\n");
    f.stage("tracked.txt");
    f.commit("ahead");
    let (head, upstream) = available(reader().summary(f.root()).await);
    assert_eq!(head.kind, GitHeadKind::Branch);
    assert_eq!(head.name.as_deref(), Some("main"));
    let upstream = upstream.unwrap();
    assert_eq!((upstream.ahead, upstream.behind), (1, 0));
    assert_eq!(upstream.name, "origin/main");
    assert_eq!(upstream.basis, "last_fetch");
    // Move only the measured remote-tracking ref to a divergent commit, without a fetch.
    let tree = format!("{base}^{{tree}}");
    let remote = f.git(&["commit-tree", "-p", &base, "-m", "remote", &tree]);
    f.git(&["update-ref", "refs/remotes/origin/main", &remote]);
    let (_, upstream) = available(reader().summary(f.root()).await);
    let upstream = upstream.unwrap();
    assert_eq!((upstream.ahead, upstream.behind), (1, 1));
    f.git(&["update-ref", "-d", "refs/remotes/origin/main"]);
    assert_eq!(
        reader().summary(f.root()).await,
        GitSummary::Unavailable {
            reason: GitReason::TrackingUnavailable
        }
    );
}

/// An upstream whose name isn't UTF-8 is measured but can't be named, which is not the same as
/// tracking that can't be measured. The ref is packed: macOS allows no such file name.
#[cfg(unix)]
#[tokio::test]
async fn an_upstream_name_that_is_not_utf8_is_unsupported() {
    let f = Fixture::new();
    let head = f.head();
    let mut packed = format!("# pack-refs with: peeled fully-peeled sorted \n{head} ").into_bytes();
    packed.extend_from_slice(b"refs/remotes/origin/caf\xe9\n");
    fs::write(f.git_dir().join("packed-refs"), packed).unwrap();
    let config = f.git_dir().join("config");
    let mut text = fs::read(&config).unwrap();
    text.extend_from_slice(
        b"[remote \"origin\"]\n\turl = https://example.invalid/never-contact\n\
          \tfetch = +refs/heads/*:refs/remotes/origin/*\n\
          [branch \"main\"]\n\tremote = origin\n\tmerge = refs/heads/caf\xe9\n",
    );
    fs::write(&config, text).unwrap();
    assert_eq!(
        reader().summary(f.root()).await,
        GitSummary::Unavailable {
            reason: GitReason::UnsupportedPath
        }
    );
}

/// A repository with SHA-256 object IDs is read like any other.
#[tokio::test]
async fn a_sha256_repository_is_measured() {
    let f = Fixture::with_options(&["--object-format=sha256"]);
    f.write("tracked.txt", "changed\n");
    let (head, _) = available(reader().summary(f.root()).await);
    assert_eq!(head.name.as_deref(), Some("main"));
    assert_eq!(head.commit.len(), 64);
    let changes = reader().status(f.root()).await.changes.unwrap();
    assert_eq!(changes.len(), 1, "{changes:?}");
    let diff = reader().diff(f.root(), "tracked.txt").await.unwrap();
    assert_eq!(diff.file.unwrap().hunks.len(), 1);
}

/// Refs in a reftable are not supported. That is what the repository's own config says: a file
/// that it includes, or the user's config, changes nothing. The format is written by hand,
/// because an older Git can't make such a repository.
#[tokio::test]
async fn a_reftable_repository_is_unavailable() {
    let f = Fixture::new();
    let format = "[extensions]\n\trefStorage = reftable\n";
    let home = tempfile::tempdir().unwrap();
    fs::write(home.path().join(".gitconfig"), format).unwrap();
    fs::write(f.git_dir().join("included"), format).unwrap();
    f.config("include.path", "included");
    let reader = reader().with_home(home.path());
    available(reader.summary(f.root()).await);
    let own = f.git_dir().join("config");
    let text = fs::read_to_string(&own).unwrap();
    let text = text.replace("repositoryformatversion = 0", "repositoryformatversion = 1");
    let after = "[include]\n\tpath = included\n";
    fs::write(&own, format!("{text}{format}{after}")).unwrap();
    fs::write(
        f.git_dir().join("included"),
        format.replace("reftable", "files"),
    )
    .unwrap();
    assert_eq!(
        reader.summary(f.root()).await,
        GitSummary::Unavailable {
            reason: GitReason::InvalidRepository
        }
    );
}

#[tokio::test]
async fn detached_no_upstream_non_repository_and_unborn_are_explicit() {
    let f = Fixture::new();
    let (head, upstream) = available(reader().summary(f.root()).await);
    assert_eq!(head.name.as_deref(), Some("main"));
    assert!(upstream.is_none());
    let oid = f.head();
    f.git(&["checkout", "-q", "--detach"]);
    let (head, upstream) = available(reader().summary(f.root()).await);
    assert_eq!(head.kind, GitHeadKind::Detached);
    assert_eq!(head.name, None);
    assert_eq!(head.commit, oid);
    assert_eq!(head.short_commit, oid[..7]);
    assert!(upstream.is_none());
    let plain = tempfile::tempdir().unwrap();
    assert_eq!(
        reader().summary(plain.path()).await,
        GitSummary::Unavailable {
            reason: GitReason::NotRepository
        }
    );
    let result = reader().status(plain.path()).await;
    assert!(result.changes.is_none());
    git(plain.path(), &["init", "-q"]);
    assert_eq!(
        reader().summary(plain.path()).await,
        GitSummary::Unavailable {
            reason: GitReason::UnbornHead
        }
    );
}

#[tokio::test]
async fn linked_worktree_reads_its_own_head() {
    let f = Fixture::new();
    let parent = tempfile::tempdir().unwrap();
    let path = parent.path().join("linked");
    f.git(&["worktree", "add", "-q", path.to_str().unwrap()]);
    let (head, _) = available(reader().summary(&path).await);
    assert_eq!(head.name.as_deref(), Some("linked"));
    fs::write(path.join("tracked.txt"), "linked modification\n").unwrap();
    let status = reader().status(&path).await;
    assert_eq!(status.changes.unwrap()[0].path, "tracked.txt");
    assert!(reader().status(f.root()).await.changes.unwrap().is_empty());
}

/// #483: the cleared child environment keeps the user's home, so the Git view honors the
/// global excludes file (`~/.config/git/ignore`) and `core.excludesFile` as Git does.
#[tokio::test]
async fn status_honors_the_users_global_excludes() {
    let f = Fixture::new();
    f.write("kept.txt", "new\n");
    f.write("scratch.log", "global default excludes\n");
    f.write("notes.tmp", "configured excludes file\n");
    let paths = |status: trellis::git_status::GitStatus| {
        let mut paths: Vec<_> = status
            .changes
            .unwrap()
            .into_iter()
            .map(|c| c.path)
            .collect();
        paths.sort();
        paths
    };
    let empty = tempfile::tempdir().unwrap();
    assert_eq!(
        paths(reader().with_home(empty.path()).status(f.root()).await),
        ["kept.txt", "notes.tmp", "scratch.log"]
    );
    let home = tempfile::tempdir().unwrap();
    fs::create_dir_all(home.path().join(".config/git")).unwrap();
    fs::write(home.path().join(".config/git/ignore"), "*.log\n").unwrap();
    assert_eq!(
        paths(reader().with_home(home.path()).status(f.root()).await),
        ["kept.txt", "notes.tmp"]
    );
    let excludes = home.path().join("excludes");
    fs::write(&excludes, "*.tmp\n").unwrap();
    fs::write(
        home.path().join(".gitconfig"),
        format!("[core]\n\texcludesFile = {}\n", excludes.display()),
    )
    .unwrap();
    // A configured excludes file replaces the default one, as in Git.
    assert_eq!(
        paths(reader().with_home(home.path()).status(f.root()).await),
        ["kept.txt", "scratch.log"]
    );
}

#[tokio::test]
async fn status_and_diff_measure_net_head_with_rename_delete_added_and_ignored() {
    let f = Fixture::new();
    f.write("deleted.txt", "delete me\n");
    f.stage("deleted.txt");
    f.write("rename-old.txt", "rename me without editing\n");
    f.stage("rename-old.txt");
    f.write(".gitignore", "ignored.txt\n");
    f.stage(".gitignore");
    f.commit("baseline");
    f.write("tracked.txt", "staged\n");
    f.stage("tracked.txt");
    f.write("tracked.txt", "final without newline");
    fs::rename(
        f.root().join("rename-old.txt"),
        f.root().join("rename-new.txt"),
    )
    .unwrap();
    fs::remove_file(f.root().join("deleted.txt")).unwrap();
    f.write("untracked.txt", "new\n");
    f.write("ignored.txt", "hidden\n");
    f.write("added.txt", "staged addition\n");
    f.stage("added.txt");
    let status = reader().status(f.root()).await;
    let summary = serde_json::to_value(reader().summary(f.root()).await).unwrap();
    let expected = serde_json::json!({"state": "available", "changedFiles": 5});
    assert_eq!(summary["workingTree"], expected);
    assert_eq!(
        serde_json::to_value(&status.git).unwrap()["workingTree"],
        expected
    );
    let changes = status.changes.unwrap();
    assert_eq!(changes.len(), 5, "{changes:?}");
    assert!(changes.iter().any(|c| c.path == "rename-new.txt"
        && c.previous_path.as_deref() == Some("rename-old.txt")
        && c.status == GitChangeKind::Renamed));
    assert!(
        changes
            .iter()
            .any(|c| c.path == "deleted.txt" && c.status == GitChangeKind::Deleted)
    );
    assert!(
        changes
            .iter()
            .any(|c| c.path == "untracked.txt" && c.status == GitChangeKind::Added)
    );
    let file = reader()
        .diff(f.root(), "tracked.txt")
        .await
        .unwrap()
        .file
        .unwrap();
    assert!(!file.binary);
    let texts: Vec<_> = file
        .hunks
        .iter()
        .flat_map(|h| h.lines.iter().map(|l| l.text.as_str()))
        .collect();
    assert!(texts.contains(&"original\n"));
    assert!(texts.contains(&"final without newline"));
    assert!(!texts.contains(&"staged\n"));
    let deleted = reader()
        .diff(f.root(), "deleted.txt")
        .await
        .unwrap()
        .file
        .unwrap();
    assert_eq!(deleted.status, GitChangeKind::Deleted);
    assert_eq!(
        reader()
            .diff(f.root(), "rename-old.txt")
            .await
            .unwrap()
            .file
            .unwrap()
            .path,
        "rename-new.txt"
    );
    assert_eq!(
        reader().diff(f.root(), "not-changed").await,
        Err(GitRequestError::NotFound)
    );
    assert_eq!(
        reader().diff(f.root(), "../tracked.txt").await,
        Err(GitRequestError::InvalidPath)
    );
}

#[tokio::test]
async fn staged_edit_undone_in_worktree_is_clean_and_binary_is_not_suppressed() {
    let f = Fixture::new();
    f.write("tracked.txt", "staged change\n");
    f.stage("tracked.txt");
    f.write("tracked.txt", "original\n");
    assert!(reader().status(f.root()).await.changes.unwrap().is_empty());
    fs::write(f.root().join("binary.bin"), b"before\0binary").unwrap();
    f.stage("binary.bin");
    f.commit("binary");
    fs::write(f.root().join("binary.bin"), b"after\0binary").unwrap();
    let result = reader()
        .diff(f.root(), "binary.bin")
        .await
        .unwrap()
        .file
        .unwrap();
    assert!(result.binary);
    assert!(result.hunks.is_empty());
}

#[tokio::test]
async fn summary_count_reuses_complete_net_changes_and_successful_selected_counts() {
    let f = Fixture::new();
    let summary = serde_json::to_value(reader().summary(f.root()).await).unwrap();
    assert_eq!(
        summary["workingTree"],
        serde_json::json!({"state": "available", "changedFiles": 0})
    );
    f.write("deleted.txt", "delete me\n");
    f.stage("deleted.txt");
    f.write("rename-old.txt", "rename me without editing\n");
    f.stage("rename-old.txt");
    f.write(".gitignore", "ignored.txt\n");
    f.stage(".gitignore");
    f.commit("baseline");
    f.write("tracked.txt", "staged\n");
    f.stage("tracked.txt");
    f.write("tracked.txt", "original\n"); // Staged-only edit undone: not changed.
    fs::rename(
        f.root().join("rename-old.txt"),
        f.root().join("rename-new.txt"),
    )
    .unwrap();
    fs::remove_file(f.root().join("deleted.txt")).unwrap();
    f.write("untracked.txt", "new\n");
    f.write("ignored.txt", "hidden\n");
    let status = reader().status(f.root()).await;
    let changes = status.changes.unwrap();
    assert_eq!(changes.len(), 3, "{changes:?}");
    let expected = serde_json::json!({"state": "available", "changedFiles": 3});
    let summary = serde_json::to_value(reader().summary(f.root()).await).unwrap();
    assert_eq!(summary["workingTree"], expected);
    assert!(summary.get("changes").is_none());
    assert_eq!(
        serde_json::to_value(status.git).unwrap()["workingTree"],
        expected
    );
    let diff = reader().diff(f.root(), "rename-new.txt").await.unwrap();
    assert_eq!(
        serde_json::to_value(diff.git).unwrap()["workingTree"],
        expected
    );
}

#[tokio::test]
async fn conflicted_index_is_unavailable_never_clean() {
    let f = Fixture::new();
    let head = f.head();
    f.git(&["update-ref", "refs/remotes/origin/main", &head]);
    f.track_origin();
    git_conflict(f.root(), "tracked.txt");
    let summary = serde_json::to_value(reader().summary(f.root()).await).unwrap();
    assert_eq!(summary["state"], "available");
    assert_eq!(summary["head"]["name"], "main");
    assert_eq!(
        summary["upstream"],
        serde_json::json!({
            "name": "origin/main", "ahead": 0, "behind": 0, "basis": "last_fetch"
        })
    );
    assert_eq!(
        summary["workingTree"],
        serde_json::json!({"state": "unavailable", "reason": "conflicted"})
    );
    let status = reader().status(f.root()).await;
    assert_eq!(
        status.git,
        GitSummary::Unavailable {
            reason: GitReason::Conflicted
        }
    );
    assert!(status.changes.is_none());
}

#[tokio::test]
async fn large_diff_returns_typed_complete_failure() {
    let f = Fixture::new();
    f.write(
        "large.txt",
        &"content line with enough bytes\n".repeat(RESPONSE_LIMIT / 20),
    );
    let result = reader().diff(f.root(), "large.txt").await.unwrap();
    assert_eq!(
        result.git,
        GitSummary::Unavailable {
            reason: GitReason::ResponseTooLarge
        }
    );
    assert!(result.file.is_none());
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_trellis"))
        .args(["git-read", "--mode", "diff", "--root"])
        .arg(f.root())
        .args(["--path", "large.txt"])
        .output()
        .unwrap();
    crate::child::assert_cli_success(&output, "output");
    assert!(output.stdout.len() <= RESPONSE_LIMIT);
    let _: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
}

#[cfg(unix)]
fn script(path: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}
#[cfg(unix)]
#[tokio::test]
async fn configured_programs_do_not_run_and_index_bytes_and_stat_do_not_change() {
    use std::os::unix::fs::MetadataExt;
    let f = Fixture::new();
    let programs = tempfile::tempdir().unwrap();
    let sentinel = programs.path().join("executed");
    let helper = programs.path().join("helper");
    script(
        &helper,
        &format!("#!/bin/sh\nprintf called >> '{}'\n", sentinel.display()),
    );
    let hooks = programs.path().join("hooks");
    fs::create_dir(&hooks).unwrap();
    for hook in [
        "post-index-change",
        "pre-commit",
        "post-checkout",
        "fsmonitor-watchman",
    ] {
        script(
            &hooks.join(hook),
            &format!("#!/bin/sh\nprintf called >> '{}'\n", sentinel.display()),
        );
    }
    // Set dangerous config only after creating the baseline fixture.
    f.config("core.hooksPath", hooks.to_str().unwrap());
    f.config("core.fsmonitor", helper.to_str().unwrap());
    f.config("credential.helper", &format!("!{}", helper.display()));
    for key in [
        "filter.probe.clean",
        "filter.probe.smudge",
        "filter.probe.process",
        "diff.probe.command",
        "diff.probe.textconv",
        "diff.external",
    ] {
        f.config(key, helper.to_str().unwrap());
    }
    f.write(".gitattributes", "tracked.txt filter=probe diff=probe\n");
    f.write("tracked.txt", "modified\n");
    let index_path = f.git_dir().join("index");
    let before_bytes = fs::read(&index_path).unwrap();
    let before = fs::metadata(&index_path).unwrap();
    available(reader().summary(f.root()).await);
    let status = reader().status(f.root()).await;
    assert!(status.changes.is_some());
    let diff = reader().diff(f.root(), "tracked.txt").await.unwrap();
    assert!(diff.file.is_some());
    assert!(!sentinel.exists(), "configured repository program executed");
    assert_eq!(fs::read(&index_path).unwrap(), before_bytes);
    let after = fs::metadata(&index_path).unwrap();
    assert_eq!(
        (
            before.ino(),
            before.len(),
            before.mtime(),
            before.mtime_nsec(),
            before.ctime(),
            before.ctime_nsec()
        ),
        (
            after.ino(),
            after.len(),
            after.mtime(),
            after.mtime_nsec(),
            after.ctime(),
            after.ctime_nsec()
        )
    );
}

/// Index entries whose recorded times are out of date are not refreshed. Neither the checkout's index nor a submodule's is written, although both hold such entries.
#[tokio::test]
async fn out_of_date_index_entries_are_not_refreshed() {
    let f = Fixture::new();
    let sub = Fixture::new();
    let nested = f.root().join("sub");
    // A repository inside the checkout, added as a gitlink.
    fs::rename(sub.root().join(".git"), {
        fs::create_dir(&nested).unwrap();
        nested.join(".git")
    })
    .unwrap();
    fs::write(nested.join("tracked.txt"), "original\n").unwrap();
    f.write(".gitignore", "ignored.txt\n");
    f.stage(".gitignore");
    f.stage("sub");
    f.commit("submodule");
    // An added file that is ignored is compared through the index.
    f.write("ignored.txt", "tracked all the same\n");
    f.stage("ignored.txt");
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    for file in ["ignored.txt", "tracked.txt", "sub/tracked.txt"] {
        let file = fs::File::options()
            .write(true)
            .open(f.root().join(file))
            .unwrap();
        file.set_modified(old).unwrap();
    }
    let indexes = [f.git_dir().join("index"), nested.join(".git/index")];
    let read = || indexes.each_ref().map(|path| fs::read(path).unwrap());
    let before = read();
    let changes = reader().status(f.root()).await.changes.unwrap();
    let listed: Vec<_> = changes.iter().map(|c| c.path.as_str()).collect();
    assert_eq!(listed, ["ignored.txt"]);
    assert!(reader().diff(f.root(), "ignored.txt").await.is_ok());
    assert!(read() == before, "an index was written");
}

#[cfg(unix)]
#[tokio::test]
async fn deadline_kills_and_reaps_child_and_cancellation_also_cleans_up() {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("slow");
    let pid_file = dir.path().join("pid");
    // exec keeps the PID: the child blocks without burning CPU or leaving descendants.
    script(
        &exe,
        &format!(
            "#!/bin/sh\nprintf '%s' $$ > '{}'\nexec /bin/sleep 600\n",
            pid_file.display()
        ),
    );
    let start = std::time::Instant::now();
    let result = GitReader::new(exe.clone()).summary(dir.path()).await;
    assert_eq!(
        result,
        GitSummary::Unavailable {
            reason: GitReason::DeadlineExceeded
        }
    );
    assert!(start.elapsed() >= READ_DEADLINE);
    // The child sleeps far past the backstop: only the deadline ends the read
    // inside it.
    assert!(start.elapsed() < trellis::testing::HANG_BACKSTOP);
    let pid: i32 = fs::read_to_string(&pid_file).unwrap().parse().unwrap();
    assert_reaped(pid).await;
    fs::remove_file(&pid_file).unwrap();
    let root = dir.path().to_owned();
    let task = tokio::spawn(async move { GitReader::new(exe).summary(&root).await });
    let pid = tokio::time::timeout(trellis::testing::HANG_BACKSTOP, async {
        loop {
            if let Ok(text) = fs::read_to_string(&pid_file)
                && let Ok(pid) = text.parse::<i32>()
            {
                break pid;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    task.abort();
    let _ = task.await;
    assert_reaped(pid).await;
}
#[cfg(unix)]
async fn assert_reaped(pid: i32) {
    tokio::time::timeout(trellis::testing::HANG_BACKSTOP, async {
        loop {
            // ESRCH proves the PID is gone, not merely that a kill was sent.
            if unsafe { libc::kill(pid, 0) } == -1
                && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let mut status = 0;
    assert_eq!(
        unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) },
        -1
    );
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::ECHILD)
    );
}

#[tokio::test]
async fn staged_deletion_and_recreation_compares_current_content_with_head() {
    let f = Fixture::new();
    f.git(&["rm", "-q", "--cached", "tracked.txt"]);
    // HEAD=A, index absent, worktree=A: staging does not invent a net change.
    assert!(reader().status(f.root()).await.changes.unwrap().is_empty());
    assert_eq!(
        reader().diff(f.root(), "tracked.txt").await,
        Err(GitRequestError::NotFound)
    );
    // HEAD=A, index absent, worktree=B: this is Modified, never Deleted.
    f.write("tracked.txt", "recreated\n");
    let changes = reader().status(f.root()).await.changes.unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].status, GitChangeKind::Modified);
    let file = reader()
        .diff(f.root(), "tracked.txt")
        .await
        .unwrap()
        .file
        .unwrap();
    assert_eq!(file.status, GitChangeKind::Modified);
    let lines: Vec<_> = file
        .hunks
        .iter()
        .flat_map(|h| h.lines.iter().map(|line| line.text.as_str()))
        .collect();
    assert!(lines.contains(&"original\n"));
    assert!(lines.contains(&"recreated\n"));
}

#[tokio::test]
async fn staged_addition_removed_from_worktree_is_not_a_net_change() {
    let f = Fixture::new();
    f.write("added.txt", "staged but absent\n");
    f.stage("added.txt");
    fs::remove_file(f.root().join("added.txt")).unwrap();
    assert!(reader().status(f.root()).await.changes.unwrap().is_empty());
    assert_eq!(
        reader().diff(f.root(), "added.txt").await,
        Err(GitRequestError::NotFound)
    );
}

/// #976: Git reports an untracked nested repository as one `nested/` entry. It is one
/// added, nontext change; the rest of the working tree still reports, and a path that
/// is really unsupported still fails the whole change set.
#[tokio::test]
async fn untracked_nested_repository_is_one_added_nontext_change() {
    let f = Fixture::new();
    let nested = f.root().join("nested");
    fs::create_dir(&nested).unwrap();
    git(&nested, &["init", "-q"]);
    fs::write(nested.join("inner.txt"), "inside the nested checkout\n").unwrap();
    f.write("tracked.txt", "edited\n");
    let summary = serde_json::to_value(reader().summary(f.root()).await).unwrap();
    assert_eq!(
        summary["workingTree"],
        serde_json::json!({"state": "available", "changedFiles": 2}),
        "{summary}"
    );
    let changes = reader().status(f.root()).await.changes.unwrap();
    let listed: Vec<_> = changes
        .iter()
        .map(|c| (c.path.as_str(), c.status))
        .collect();
    assert_eq!(
        listed,
        [
            ("nested", GitChangeKind::Added),
            ("tracked.txt", GitChangeKind::Modified)
        ]
    );
    let file = reader()
        .diff(f.root(), "nested")
        .await
        .unwrap()
        .file
        .unwrap();
    assert_eq!(
        (file.path.as_str(), file.status),
        ("nested", GitChangeKind::Added)
    );
    assert!(file.binary);
    assert!(file.hunks.is_empty());
    assert_eq!(
        reader().diff(f.root(), "nested/inner.txt").await,
        Err(GitRequestError::NotFound)
    );
    f.write("back\\slash.txt", "unsupported spelling\n");
    let summary = serde_json::to_value(reader().summary(f.root()).await).unwrap();
    assert_eq!(
        summary["workingTree"],
        serde_json::json!({"state": "unavailable", "reason": "unsupported_path"}),
        "{summary}"
    );
}

#[tokio::test]
async fn ignored_index_tracked_addition_is_measured_and_can_be_a_rename_target() {
    let f = Fixture::new();
    let path = "ignored/deep/[literal].txt";
    fs::create_dir_all(f.root().join("ignored/deep")).unwrap();
    f.write(path, "original\n");
    f.stage(path);
    f.write(".gitignore", "ignored/\n");
    f.stage(".gitignore");
    // Do not commit the added ignored file: HEAD deliberately has no entry.
    f.write(path, "current ignored tracked content\n");
    let changes = reader().status(f.root()).await.changes.unwrap();
    assert!(
        changes
            .iter()
            .any(|change| change.path == path && change.status == GitChangeKind::Added)
    );
    let file = reader().diff(f.root(), path).await.unwrap().file.unwrap();
    assert_eq!(file.status, GitChangeKind::Added);
    assert!(
        file.hunks
            .iter()
            .flat_map(|h| &h.lines)
            .any(|line| line.text == "current ignored tracked content\n")
    );
    // The supplemental Added delta must be eligible for rename detection.
    f.write(path, "original\n");
    fs::remove_file(f.root().join("tracked.txt")).unwrap();
    let rename_status = reader().status(f.root()).await;
    let result = reader().diff(f.root(), "tracked.txt").await.unwrap();
    assert!(
        result.file.is_some(),
        "rename result: {result:?}; status: {rename_status:?}"
    );
    let file = result.file.unwrap();
    assert_eq!(file.status, GitChangeKind::Renamed);
    assert_eq!(file.path, path);
    assert_eq!(file.previous_path.as_deref(), Some("tracked.txt"));
    fs::remove_file(f.root().join(path)).unwrap();
    assert!(
        !reader()
            .status(f.root())
            .await
            .changes
            .unwrap()
            .iter()
            .any(|change| change.path == path)
    );
}

#[tokio::test]
async fn repository_workdir_cannot_redirect_selected_root() {
    let f = Fixture::new();
    let other = tempfile::tempdir().unwrap();
    fs::write(
        other.path().join("tracked.txt"),
        "outside selected checkout\n",
    )
    .unwrap();
    f.config("core.worktree", other.path().to_str().unwrap());
    let expected = GitSummary::Unavailable {
        reason: GitReason::InvalidRepository,
    };
    assert_eq!(reader().summary(f.root()).await, expected);
    let status = reader().status(f.root()).await;
    assert_eq!(status.git, expected);
    assert!(status.changes.is_none());
    let diff = reader().diff(f.root(), "tracked.txt").await.unwrap();
    assert_eq!(diff.git, expected);
    assert!(diff.file.is_none());
}

#[tokio::test]
async fn missing_or_noncommit_head_never_reports_available() {
    let f = Fixture::new();
    let missing = "1111111111111111111111111111111111111111";
    fs::write(f.git_dir().join("refs/heads/main"), format!("{missing}\n")).unwrap();
    assert_eq!(
        reader().summary(f.root()).await,
        GitSummary::Unavailable {
            reason: GitReason::InvalidRepository
        }
    );
    // Equal missing HEAD/tracking OIDs must not pass graph's equality shortcut.
    fs::create_dir_all(f.git_dir().join("refs/remotes/origin")).unwrap();
    fs::write(
        f.git_dir().join("refs/remotes/origin/main"),
        format!("{missing}\n"),
    )
    .unwrap();
    f.track_origin();
    assert_eq!(
        reader().summary(f.root()).await,
        GitSummary::Unavailable {
            reason: GitReason::InvalidRepository
        }
    );
    let blob = git_input(f.root(), &["hash-object", "-w", "--stdin"], "not a commit");
    fs::write(f.git_dir().join("refs/heads/main"), format!("{blob}\n")).unwrap();
    assert_eq!(
        reader().summary(f.root()).await,
        GitSummary::Unavailable {
            reason: GitReason::InvalidRepository
        }
    );
}

#[tokio::test]
async fn missing_or_noncommit_tracking_object_never_reports_counts() {
    let f = Fixture::new();
    let valid = f.head();
    f.git(&["update-ref", "refs/remotes/origin/main", &valid]);
    f.track_origin();
    let ref_path = f.git_dir().join("refs/remotes/origin/main");
    fs::write(&ref_path, "1111111111111111111111111111111111111111\n").unwrap();
    let expected = GitSummary::Unavailable {
        reason: GitReason::TrackingUnavailable,
    };
    assert_eq!(reader().summary(f.root()).await, expected);
    let blob = git_input(f.root(), &["hash-object", "-w", "--stdin"], "not a commit");
    fs::write(&ref_path, format!("{blob}\n")).unwrap();
    assert_eq!(reader().summary(f.root()).await, expected);
}

#[cfg(unix)]
fn captured_summary(f: &Fixture) -> serde_json::Value {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_trellis"))
        .args(["git-read", "--mode", "summary", "--root"])
        .arg(f.root())
        .output()
        .unwrap();
    crate::child::cli_json(&output, "git-read summary")["result"].clone()
}

#[cfg(unix)]
fn head_response(summary: &serde_json::Value) -> String {
    serde_json::json!({"mode": "head", "result": {"Ok": {
        "head": summary["head"], "upstream": summary["upstream"]
    }}})
    .to_string()
}

#[cfg(unix)]
#[tokio::test]
async fn count_child_timeout_preserves_head_and_reaps_child() {
    let f = Fixture::new();
    let expected = captured_summary(&f);
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("reader");
    let pid_file = dir.path().join("count-pid");
    script(
        &exe,
        &format!(
            "#!/bin/sh\nif [ \"$5\" = head ]; then printf '%s' '{}'; else printf '%s' $$ > '{}'; exec /bin/sleep 60; fi\n",
            head_response(&expected),
            pid_file.display()
        ),
    );
    let result = serde_json::to_value(GitReader::new(exe).summary(f.root()).await).unwrap();
    let pid: i32 = fs::read_to_string(pid_file).unwrap().parse().unwrap();
    assert_reaped(pid).await;
    assert_eq!(result["head"], expected["head"]);
    assert_eq!(result["upstream"], expected["upstream"]);
    assert_eq!(
        result["workingTree"],
        serde_json::json!({
            "state": "unavailable", "reason": "deadline_exceeded"
        })
    );
}

#[cfg(unix)]
#[tokio::test]
async fn oversized_count_response_preserves_head() {
    let f = Fixture::new();
    let expected = captured_summary(&f);
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("reader");
    let payload = dir.path().join("oversized");
    fs::write(&payload, vec![b'x'; RESPONSE_LIMIT + 1]).unwrap();
    script(
        &exe,
        &format!(
            "#!/bin/sh\nif [ \"$5\" = head ]; then printf '%s' '{}'; else exec /bin/cat '{}'; fi\n",
            head_response(&expected),
            payload.display()
        ),
    );
    let result = serde_json::to_value(GitReader::new(exe).summary(f.root()).await).unwrap();
    assert_eq!(result["head"], expected["head"]);
    assert_eq!(
        result["workingTree"],
        serde_json::json!({
            "state": "unavailable", "reason": "response_too_large"
        })
    );
}

#[cfg(unix)]
#[tokio::test]
async fn count_from_a_changed_head_or_upstream_is_not_combined_with_first_read() {
    let f = Fixture::new();
    let expected = captured_summary(&f);
    for change in ["head", "upstream"] {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("reader");
        let mut changed = expected.clone();
        if change == "head" {
            changed["head"]["name"] = serde_json::json!("other-branch");
        } else {
            changed["upstream"] = serde_json::json!({
                "name": "origin/main", "ahead": 1, "behind": 0, "basis": "last_fetch"
            });
        }
        changed["workingTree"] = serde_json::json!({"state": "available", "changedFiles": 12});
        let count_response = serde_json::json!({"mode": "summary", "result": changed});
        script(
            &exe,
            &format!(
                "#!/bin/sh\nif [ \"$5\" = head ]; then printf '%s' '{}'; else printf '%s' '{}'; fi\n",
                head_response(&expected),
                count_response
            ),
        );
        let result = serde_json::to_value(GitReader::new(exe).summary(f.root()).await).unwrap();
        assert_eq!(result["head"], expected["head"]);
        assert_eq!(result["upstream"], expected["upstream"]);
        assert_eq!(
            result["workingTree"],
            serde_json::json!({
                "state": "unavailable", "reason": "git_changed"
            })
        );
    }
}

/// The changes as `status path`.
async fn listed(f: &Fixture) -> Vec<String> {
    let status = reader().status(f.root()).await;
    let changes = status.changes.unwrap_or_else(|| panic!("{:?}", status.git));
    let line =
        |change: trellis::git_status::GitChange| format!("{:?} {}", change.status, change.path);
    changes.into_iter().map(line).collect()
}
async fn unavailable(f: &Fixture) -> GitReason {
    match reader().status(f.root()).await.git {
        GitSummary::Unavailable { reason } => reason,
        other => panic!("{other:?}"),
    }
}
/// Another repository's commit, checked out at `sub`.
fn with_submodule() -> Fixture {
    let (f, other) = (Fixture::new(), Fixture::new());
    let sub = f.root().join("sub");
    fs::create_dir(&sub).unwrap();
    fs::rename(other.git_dir(), sub.join(".git")).unwrap();
    git(&sub, &["reset", "-q", "--hard"]);
    f.write(
        ".gitmodules",
        "[submodule \"s\"]\n\tpath = sub\n\turl = ./s\n",
    );
    f.git(&["add", "-A"]);
    f.commit("submodule");
    f
}

/// `refs/replace` changes neither which files count as changed nor their diffs.
#[tokio::test]
async fn replaced_objects_are_not_used() {
    let f = Fixture::new();
    let old = f.git(&["rev-parse", "HEAD:tracked.txt"]);
    let new = git_input(f.root(), &["hash-object", "-w", "--stdin"], "replaced\n");
    f.git(&["replace", &old, &new]);
    assert!(listed(&f).await.is_empty());
    f.write("tracked.txt", "replaced\n");
    assert_eq!(listed(&f).await, ["Modified tracked.txt"]);
    let diff = reader().diff(f.root(), "tracked.txt").await.unwrap();
    let hunks = diff.file.unwrap().hunks;
    let lines: Vec<_> = hunks[0].lines.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(lines, ["original\n", "replaced\n"]);
}

/// A file that Git leaves out of the checkout is compared by what the index has for it: its
/// mode, its content and its name.
#[tokio::test]
async fn files_left_out_of_the_checkout_keep_their_staged_changes() {
    let f = Fixture::new();
    f.git(&["update-index", "--skip-worktree", "tracked.txt"]);
    fs::remove_file(f.root().join("tracked.txt")).unwrap();
    assert!(listed(&f).await.is_empty());
    let blob = f.git(&["rev-parse", "HEAD:tracked.txt"]);
    let entry = format!("100755,{blob},tracked.txt");
    f.git(&["update-index", "--cacheinfo", &entry]);
    f.git(&["update-index", "--skip-worktree", "tracked.txt"]);
    assert_eq!(listed(&f).await, ["Modified tracked.txt"]);
    let staged = git_input(f.root(), &["hash-object", "-w", "--stdin"], "staged\n");
    let entry = format!("100644,{staged},tracked.txt");
    f.git(&["update-index", "--cacheinfo", &entry]);
    f.git(&["update-index", "--skip-worktree", "tracked.txt"]);
    let diff = reader().diff(f.root(), "tracked.txt").await.unwrap();
    let hunks = diff.file.unwrap().hunks;
    let lines: Vec<_> = hunks[0].lines.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(lines, ["original\n", "staged\n"]);
    // A file that is there counts, whatever its mark says.
    f.write("tracked.txt", "present\n");
    assert_eq!(listed(&f).await, ["Modified tracked.txt"]);

    for sparse_index in ["--no-sparse-index", "--sparse-index"] {
        let f = Fixture::new();
        for folder in ["in", "out"] {
            fs::create_dir(f.root().join(folder)).unwrap();
            f.write(&format!("{folder}/a.txt"), &format!("{folder}\n"));
        }
        f.git(&["add", "-A"]);
        f.commit("folders");
        f.git(&["sparse-checkout", "set", "--cone", sparse_index, "in"]);
        assert!(!f.root().join("out").exists());
        assert!(listed(&f).await.is_empty(), "{sparse_index}");
        f.git(&["mv", "--sparse", "out/a.txt", "out/b.txt"]);
        assert_eq!(listed(&f).await, ["Renamed out/b.txt"], "{sparse_index}");
        // Collapsed again, the folder's own tree differs from HEAD.
        f.commit("rename");
        f.git(&["sparse-checkout", "reapply"]);
        assert!(listed(&f).await.is_empty(), "{sparse_index}");
        f.git(&["reset", "-q", "--soft", "HEAD~1"]);
        let entries = f.git(&["ls-files", "--sparse"]);
        let collapsed = entries.lines().any(|entry| entry == "out/");
        assert_eq!(collapsed, sparse_index == "--sparse-index");
        assert_eq!(listed(&f).await, ["Renamed out/b.txt"], "{sparse_index}");
    }
}

/// A custom filter never runs. As in Git, a file that is older than the index and matches its
/// entry is unchanged. Any other file's bytes are compared: right after a clone, when file and
/// index have the same time, and after its time changes.
#[tokio::test]
async fn an_unedited_file_with_a_custom_filter_is_unchanged_if_the_index_vouches_for_it() {
    use std::time::{Duration, SystemTime};
    let set_time = |path: &Path, time| {
        let file = fs::File::options().write(true).open(path).unwrap();
        file.set_modified(time).unwrap();
    };
    let f = Fixture::new();
    f.write(".gitattributes", "*.dat filter=probe\n");
    f.write("large.dat", "real content\n");
    let (file, index) = (f.root().join("large.dat"), f.git_dir().join("index"));
    let start = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    set_time(&file, start);
    // Git records the real file's size and times with the pointer's object ID.
    let clean = "filter.probe.clean=cat >/dev/null; echo pointer";
    f.git(&["-c", clean, "add", "-A"]);
    f.commit("pointer");
    assert_eq!(f.git(&["show", "HEAD:large.dat"]), "pointer");
    assert!(listed(&f).await.is_empty());
    set_time(&index, start);
    assert_eq!(listed(&f).await, ["Modified large.dat"]);
    // Also when the index is later in the same second, and nanoseconds are to count.
    let later = |ms| start + Duration::from_millis(ms);
    f.config("gitoxide.core.useNsec", "true");
    set_time(&index, later(500));
    assert_eq!(listed(&f).await, ["Modified large.dat"]);
    set_time(&index, later(1000));
    assert!(listed(&f).await.is_empty());
    set_time(&file, later(500));
    assert_eq!(listed(&f).await, ["Modified large.dat"]);
}

/// A submodule that is in conflict, or has no commit or a staged file, has changed. That is
/// never a reason to say nothing about the checkout.
#[tokio::test]
async fn a_submodule_in_conflict_without_a_commit_or_with_a_staged_file_has_changed() {
    let f = with_submodule();
    let sub = f.root().join("sub");
    assert!(listed(&f).await.is_empty());
    git_conflict(&sub, "tracked.txt");
    assert_eq!(listed(&f).await, ["Modified sub"]);
    f.config("submodule.s.ignore", "dirty");
    assert!(listed(&f).await.is_empty());

    // `untracked` hides a new file until it is staged.
    let f = with_submodule();
    f.config("submodule.s.ignore", "untracked");
    f.write("sub/new.txt", "new\n");
    assert!(listed(&f).await.is_empty());
    git(&f.root().join("sub"), &["add", "new.txt"]);
    assert_eq!(listed(&f).await, ["Modified sub"]);

    let f = with_submodule();
    git(
        &f.root().join("sub"),
        &["checkout", "-q", "--orphan", "new"],
    );
    f.config("submodule.s.ignore", "dirty");
    assert_eq!(listed(&f).await, ["Modified sub"]);
    f.config("submodule.s.ignore", "all");
    assert!(listed(&f).await.is_empty());
}

/// A submodule's configuration can't lead to another folder. `.gitmodules` must be readable, but
/// a section without a path in it means nothing.
#[tokio::test]
async fn a_submodule_is_read_in_its_own_folder() {
    let f = with_submodule();
    let modules = fs::read_to_string(f.root().join(".gitmodules")).unwrap();
    f.write(
        ".gitmodules",
        &format!("{modules}[submodule \"x\"]\n\turl = y\n"),
    );
    assert_eq!(listed(&f).await, ["Modified .gitmodules"]);
    f.write(".gitmodules", "[submodule \"s\n");
    assert_eq!(unavailable(&f).await, GitReason::InvalidRepository);
    f.write(".gitmodules", &modules);
    let other = tempfile::tempdir().unwrap();
    let elsewhere = other.path().to_str().unwrap();
    git(
        &f.root().join("sub"),
        &["config", "core.worktree", elsewhere],
    );
    assert_eq!(unavailable(&f).await, GitReason::InvalidRepository);
}

/// What can't be read is never taken for empty, unchanged or absent.
#[tokio::test]
async fn unreadable_files_and_folders_and_missing_objects_are_unavailable() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |path: &Path, mode| {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    };
    let f = Fixture::new();
    // The file that was renamed, or another one? Its content would tell.
    let (old, new) = (f.root().join("tracked.txt"), f.root().join("new.txt"));
    fs::rename(&old, &new).unwrap();
    mode(&new, 0);
    assert_eq!(unavailable(&f).await, GitReason::Unreadable);
    mode(&new, 0o600);
    assert_eq!(listed(&f).await, ["Renamed new.txt"]);
    fs::rename(&new, &old).unwrap();
    let folder = f.root().join("folder");
    fs::create_dir(&folder).unwrap();
    mode(&folder, 0);
    let reason = unavailable(&f).await;
    mode(&folder, 0o700);
    assert_eq!(reason, GitReason::Unreadable);

    f.write("tracked.txt", "edited\n");
    let blob = f.git(&["rev-parse", "HEAD:tracked.txt"]);
    let object = f
        .git_dir()
        .join("objects")
        .join(&blob[..2])
        .join(&blob[2..]);
    fs::remove_file(object).unwrap();
    let diff = reader().diff(f.root(), "tracked.txt").await.unwrap();
    assert_eq!(
        diff.git,
        GitSummary::Unavailable {
            reason: GitReason::InvalidRepository
        }
    );
}

/// An ignore rule for a folder also holds for a link to one, such as a linked `node_modules`.
#[tokio::test]
async fn a_linked_ignored_folder_is_ignored() {
    let f = Fixture::new();
    f.write(".gitignore", "node_modules/\n");
    f.stage(".gitignore");
    f.commit("ignore");
    let other = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(other.path(), f.root().join("node_modules")).unwrap();
    assert!(listed(&f).await.is_empty());
}

/// An upstream can be a branch of the same repository, and an index can be split in two files.
#[tokio::test]
async fn a_local_upstream_and_a_split_index_are_read() {
    let f = Fixture::new();
    f.git(&["branch", "base"]);
    f.config("branch.main.remote", ".");
    f.config("branch.main.merge", "refs/heads/base");
    f.git(&["commit", "-q", "--allow-empty", "-m", "ahead"]);
    let (_, upstream) = available(reader().summary(f.root()).await);
    let upstream = upstream.unwrap();
    assert_eq!(upstream.name, "base");
    assert_eq!((upstream.ahead, upstream.behind), (1, 0));
    f.git(&["update-index", "--split-index"]);
    f.write("added.txt", "new\n");
    f.stage("added.txt");
    assert_eq!(listed(&f).await, ["Added added.txt"]);
}

/// Git's environment variables don't lead a read to another repository, folder or setting.
#[tokio::test]
async fn git_environment_variables_change_nothing() {
    let (f, other) = (Fixture::new(), Fixture::new());
    f.write("tracked.txt", "edited\n");
    let status = |vars: &[(&str, &Path)]| -> serde_json::Value {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_trellis"))
            .args(["git-read", "--mode", "status", "--root"])
            .arg(f.root())
            .envs(vars.iter().copied())
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    };
    let (dir, root) = (other.git_dir(), other.root());
    let (objects, index) = (dir.join("objects"), dir.join("index"));
    let changed = status(&[
        ("GIT_DIR", &dir),
        ("GIT_COMMON_DIR", &dir),
        ("GIT_WORK_TREE", root),
        ("GIT_INDEX_FILE", &index),
        ("GIT_OBJECT_DIRECTORY", &objects),
        ("GIT_CONFIG_COUNT", Path::new("1")),
        ("GIT_CONFIG_KEY_0", Path::new("core.worktree")),
        ("GIT_CONFIG_VALUE_0", root),
    ]);
    assert!(changed.to_string().contains("\"tracked.txt\""), "{changed}");
    assert_eq!(changed, status(&[]));
}
