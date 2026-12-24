#[path = "../support/socket_tmpdir.rs"]
mod socket_tmpdir;

use serde_json::json;
use std::io::{self, Cursor};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::thread;
use std::time::Duration;
use trellis::daemon::client::{self, CallError, StartOutcome};
use trellis::daemon::protocol::{self, Reply, Request};
use trellis::daemon::{SocketOwner, SocketPaths};

fn paths(temp: &tempfile::TempDir) -> SocketPaths {
    SocketPaths::new(&temp.path().join("trellis"))
}
fn request() -> Request {
    Request {
        id: 42,
        operation: "status".into(),
        payload: json!({"workspace":"/tmp/a"}),
    }
}

#[test]
fn election_preserves_private_socket_and_only_holder_recovers_stale_socket() {
    let temp = tempfile::tempdir().unwrap();
    let paths = paths(&temp);
    socket_tmpdir::assert_requested_socket_mode(&paths);
    let assert_clean_shutdown = || {
        assert!(!paths.socket.exists());
        assert!(paths.run.is_dir());
        if let Some(private) = paths.private_dir() {
            assert!(!private.exists());
        }
    };

    let first = SocketOwner::acquire(&paths).unwrap().unwrap();
    for dir in [paths.run.as_path(), paths.socket.parent().unwrap()] {
        assert_eq!(
            std::fs::metadata(dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
    assert_eq!(
        std::fs::metadata(&paths.socket)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    let inode = std::fs::metadata(&paths.socket).unwrap().ino();
    assert!(SocketOwner::acquire(&paths).unwrap().is_none());
    assert_eq!(std::fs::metadata(&paths.socket).unwrap().ino(), inode);
    UnixStream::connect(&paths.socket).expect("the losing candidate must leave the live socket");
    drop(first);
    assert_clean_shutdown();

    // Simulate the socket file a crashed owner would leave, including its
    // private directory when the production path falls back outside run/.
    if let Some(private) = paths.private_dir() {
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(private)
            .unwrap();
    }
    dead_socket(&paths.socket);
    let stale_inode = std::fs::metadata(&paths.socket).unwrap().ino();
    let election = std::fs::File::open(&paths.lock).unwrap();
    assert_eq!(flock(&election), 0);
    assert!(SocketOwner::acquire(&paths).unwrap().is_none());
    assert_eq!(std::fs::metadata(&paths.socket).unwrap().ino(), stale_inode);
    assert_eq!(
        UnixStream::connect(&paths.socket).unwrap_err().kind(),
        io::ErrorKind::ConnectionRefused
    );
    // Unlocked, not only closed: a child another test is starting shares the open file (#1879).
    election.unlock().unwrap();

    let next = SocketOwner::acquire(&paths).unwrap().unwrap();
    // Inode numbers are recycled, so prove replacement by behavior: the stale
    // socket file has no listener, while the new owner accepts (#131).
    UnixStream::connect(&paths.socket).expect("new owner must replace the stale socket");
    drop(next);
    assert_clean_shutdown();
}

#[test]
fn election_works_with_short_and_long_tmpdir() {
    socket_tmpdir::run_with_short_and_long_tmpdir(
        "daemon_socket::election_preserves_private_socket_and_only_holder_recovers_stale_socket",
    );
}

#[test]
fn simultaneous_starters_elect_one_socket_owner() {
    let temp = tempfile::tempdir().unwrap();
    let paths = paths(&temp);
    let barrier = Arc::new(Barrier::new(3));
    let owners: Vec<_> = (0..2)
        .map(|_| {
            let paths = paths.clone();
            let barrier = barrier.clone();
            thread::spawn(move || {
                barrier.wait();
                SocketOwner::acquire(&paths).unwrap()
            })
        })
        .collect();
    barrier.wait();
    let held: Vec<_> = owners
        .into_iter()
        .filter_map(|worker| worker.join().unwrap())
        .collect();
    assert_eq!(held.len(), 1);
    assert!(UnixStream::connect(&paths.socket).is_ok());
}

#[test]
fn bounded_frames_roundtrip_and_reject_oversized_input() {
    let mut frame = vec![];
    protocol::write_frame(&mut frame, &request()).unwrap();
    assert_eq!(
        protocol::read_frame::<Request>(&mut Cursor::new(frame)).unwrap(),
        request()
    );
    let mut oversized = Cursor::new(((protocol::MAX_FRAME + 1) as u32).to_be_bytes().to_vec());
    assert_eq!(
        protocol::read_frame::<Request>(&mut oversized)
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidData
    );
    assert_eq!(
        protocol::write_frame(
            &mut vec![],
            &json!({"data": "x".repeat(protocol::MAX_FRAME)})
        )
        .unwrap_err()
        .kind(),
        io::ErrorKind::InvalidData
    );
}

#[test]
fn interrupted_read_retries_once_but_ambiguous_mutation_is_not_replayed() {
    for read_only in [true, false] {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("socket");
        let listener = UnixListener::bind(&path).unwrap();
        let attempts = Arc::new(AtomicUsize::new(0));
        let count = attempts.clone();
        let server = thread::spawn(move || {
            let mut first = trellis::testing::accept_within_backstop(&listener);
            let received: Request = protocol::read_frame(&mut first).unwrap();
            assert_eq!(received.id, 42);
            drop(first); // Crash after receipt, before acknowledgement.
            if read_only {
                let mut second = trellis::testing::accept_within_backstop(&listener);
                let retried: Request = protocol::read_frame(&mut second).unwrap();
                assert_eq!(retried, received);
                protocol::write_frame(
                    &mut second,
                    &Reply {
                        id: 42,
                        payload: json!("ok"),
                    },
                )
                .unwrap();
            }
        });
        let result = client::call(&request(), read_only, || {
            count.fetch_add(1, Ordering::SeqCst);
            UnixStream::connect(&path)
        });
        server.join().unwrap();
        if read_only {
            assert_eq!(result.unwrap().payload, "ok");
            assert_eq!(attempts.load(Ordering::SeqCst), 2);
        } else {
            assert_eq!(result.unwrap_err(), CallError::OutcomeUnknown);
            assert_eq!(attempts.load(Ordering::SeqCst), 1);
        }
    }
}

#[test]
fn no_listener_is_typed_unavailable_and_demand_start_is_socket_only() {
    let temp = tempfile::tempdir().unwrap();
    let paths = paths(&temp);
    let mut held = None;
    let owner = client::connect_or_start(
        &paths.socket,
        || {
            let guard = SocketOwner::acquire(&paths)?.unwrap();
            // Socket startup does not create an HTTP listener or checkout index.
            assert!(!paths.run.parent().unwrap().join("indexes").exists());
            held = Some(guard);
            Ok(StartOutcome::Started)
        },
        Duration::from_millis(200),
    );
    assert!(owner.is_ok());
    drop(owner);
    drop(held);
    assert_eq!(
        client::call(&request(), false, || Err(io::Error::new(
            io::ErrorKind::NotFound,
            "off"
        )))
        .unwrap_err(),
        CallError::DaemonUnavailable
    );
}

#[test]
fn nested_cold_start_does_not_activate_a_checkout() {
    let temp = tempfile::tempdir().unwrap();
    let paths = SocketPaths::new(&temp.path().join("one/two/three/trellis"));
    let owner = SocketOwner::acquire(&paths).unwrap().unwrap();
    for dir in [
        temp.path().join("one"),
        temp.path().join("one/two"),
        temp.path().join("one/two/three"),
        paths.run.parent().unwrap().to_path_buf(),
        paths.run.clone(),
    ] {
        assert_eq!(
            std::fs::metadata(dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
    assert!(!paths.run.parent().unwrap().join("indexes").exists());
    assert!(UnixStream::connect(&paths.socket).is_ok());
    drop(owner);
}

#[test]
fn two_demand_starters_both_connect_after_one_election() {
    let temp = tempfile::tempdir().unwrap();
    let paths = paths(&temp);
    let before_start = Arc::new(Barrier::new(3));
    let owners = Arc::new(Mutex::new(Vec::new()));
    let outcomes = Arc::new(Mutex::new(Vec::new()));
    let clients: Vec<_> = (0..2)
        .map(|_| {
            let paths = paths.clone();
            let before_start = before_start.clone();
            let owners = owners.clone();
            let outcomes = outcomes.clone();
            thread::spawn(move || {
                client::connect_or_start(
                    &paths.socket,
                    || {
                        // Both clients failed the initial connect before either begins election.
                        before_start.wait();
                        let outcome = match SocketOwner::acquire(&paths)? {
                            Some(owner) => {
                                owners.lock().unwrap().push(owner);
                                StartOutcome::Started
                            }
                            None => StartOutcome::ElectionInProgress,
                        };
                        outcomes.lock().unwrap().push(outcome);
                        Ok(outcome)
                    },
                    Duration::from_secs(2),
                )
            })
        })
        .collect();
    before_start.wait();
    let streams: Vec<_> = clients
        .into_iter()
        .map(|client| client.join().unwrap())
        .collect();
    assert!(
        streams.iter().all(Result::is_ok),
        "both starters must connect"
    );
    assert_eq!(owners.lock().unwrap().len(), 1);
    let outcomes = outcomes.lock().unwrap();
    assert!(outcomes.contains(&StartOutcome::Started));
    assert!(outcomes.contains(&StartOutcome::ElectionInProgress));
}

#[test]
fn long_data_root_owner_removes_its_empty_private_socket_directory() {
    let temp = tempfile::tempdir().unwrap();
    let paths = SocketPaths::new(&temp.path().join("long-data-root-".repeat(8)));
    let private = paths.socket.parent().unwrap().to_path_buf();
    assert_ne!(
        private, paths.run,
        "the data root must be too long for run/"
    );
    assert!(private.starts_with("/tmp"));
    let owner = SocketOwner::acquire(&paths).unwrap().unwrap();
    assert!(private.is_dir());
    assert!(SocketOwner::acquire(&paths).unwrap().is_none());
    drop(owner);
    assert!(
        !private.exists(),
        "a clean shutdown left {} behind (#1338)",
        private.display()
    );

    // A successor recreates the directory; one that is not empty stays.
    let owner = SocketOwner::acquire(&paths).unwrap().unwrap();
    UnixStream::connect(&paths.socket).expect("successor serves the recreated socket");
    let other = private.join("other");
    std::fs::write(&other, b"").unwrap();
    drop(owner);
    assert!(!paths.socket.exists());
    assert!(other.exists(), "a non-empty private directory was removed");
    std::fs::remove_file(other).unwrap();
    std::fs::remove_dir(private).unwrap();
}

/// A `trellis-<uid>-<32 hex>` name under `root`; `seed` picks the hash.
fn private_socket_dir(root: &std::path::Path, uid: libc::uid_t, seed: u8) -> std::path::PathBuf {
    root.join(format!(
        "trellis-{uid}-{}",
        format!("{seed:02x}").repeat(16)
    ))
}

/// A private socket directory whose `daemon.sock` has no listener.
fn dead_socket_dir(dir: &std::path::Path) {
    std::fs::create_dir(dir).unwrap();
    dead_socket(&dir.join("daemon.sock"));
}

/// A socket file that refuses connections, as a killed daemon leaves. It never listens: a
/// closed listener still accepts while a child another test is starting shares it (#1879).
fn dead_socket(path: &std::path::Path) {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    let bytes = path.as_os_str().as_encoded_bytes();
    let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    assert!(bytes.len() < address.sun_path.len(), "{path:?}");
    address.sun_family = libc::AF_UNIX as libc::sa_family_t;
    for (slot, byte) in address.sun_path.iter_mut().zip(bytes) {
        *slot = *byte as libc::c_char;
    }
    let raw = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0) };
    assert!(raw >= 0, "{}", io::Error::last_os_error());
    let socket = unsafe { OwnedFd::from_raw_fd(raw) };
    let bound = unsafe {
        libc::bind(
            socket.as_raw_fd(),
            (&raw const address).cast(),
            size_of_val(&address) as libc::socklen_t,
        )
    };
    assert_eq!(bound, 0, "{path:?}: {}", io::Error::last_os_error());
}

fn flock(file: &std::fs::File) -> i32 {
    use std::os::fd::AsRawFd;
    unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) }
}

/// #1422: only a stale directory of this uid that is empty or holds only dead
/// sockets, and that no owner has locked, is removed. The root is a fixture,
/// never the real `/tmp`.
#[test]
fn socket_sweep_removes_only_dead_private_socket_dirs() {
    use trellis::daemon::socket_sweep::{STALE_AFTER, sweep};
    let temp = tempfile::Builder::new()
        .prefix("sweep-1422-")
        .tempdir_in("/tmp")
        .unwrap();
    let root = temp.path();
    let uid = unsafe { libc::geteuid() };
    // Everything below is older than STALE_AFTER at `now`, unless made young.
    let now = std::time::SystemTime::now() + STALE_AFTER * 2;

    let dead = private_socket_dir(root, uid, 1);
    dead_socket_dir(&dead);
    let empty = private_socket_dir(root, uid, 2);
    std::fs::create_dir(&empty).unwrap();
    let live = private_socket_dir(root, uid, 3);
    std::fs::create_dir(&live).unwrap();
    let _listener = UnixListener::bind(live.join("daemon.sock")).unwrap();
    let young = private_socket_dir(root, uid, 4);
    dead_socket_dir(&young);
    std::fs::File::open(&young)
        .unwrap()
        .set_modified(now)
        .unwrap();
    let foreign = private_socket_dir(root, uid, 5);
    dead_socket_dir(&foreign);
    std::fs::write(foreign.join("notes"), b"not a socket").unwrap();
    let own = private_socket_dir(root, uid, 6);
    dead_socket_dir(&own);
    // An owner holds its directory's lock from before it binds.
    let locked = private_socket_dir(root, uid, 7);
    dead_socket_dir(&locked);
    let lock = std::fs::File::open(&locked).unwrap();
    assert_eq!(flock(&lock), 0);
    let other_uid = private_socket_dir(root, uid + 1, 8);
    std::fs::create_dir(&other_uid).unwrap();
    let short_name = root.join(format!("trellis-{uid}-abc"));
    std::fs::create_dir(&short_name).unwrap();
    let target = root.join("target");
    std::fs::create_dir(&target).unwrap();
    let symlink = private_socket_dir(root, uid, 9);
    std::os::unix::fs::symlink(&target, &symlink).unwrap();

    let mut removed = sweep(root, Some(&own), now).removed;
    removed.sort();
    assert_eq!(removed, vec![dead.clone(), empty.clone()]);
    assert!(!dead.exists() && !empty.exists());
    for kept in [
        &live,
        &young,
        &foreign,
        &own,
        &locked,
        &other_uid,
        &short_name,
        &target,
        &symlink,
    ] {
        assert!(
            std::fs::symlink_metadata(kept).is_ok(),
            "{} was removed",
            kept.display()
        );
    }
    UnixStream::connect(live.join("daemon.sock")).expect("the live listener's socket stays");
    assert!(foreign.join("daemon.sock").exists() && foreign.join("notes").exists());
    assert!(young.join("daemon.sock").exists() && own.join("daemon.sock").exists());
    assert!(locked.join("daemon.sock").exists());
}

/// #1422: a root the sweep cannot read is an empty sweep, not a failure.
#[test]
fn socket_sweep_of_an_unreadable_root_removes_nothing() {
    let temp = tempfile::Builder::new()
        .prefix("sweep-1422-")
        .tempdir_in("/tmp")
        .unwrap();
    let root = temp.path().join("root");
    let uid = unsafe { libc::geteuid() };
    if uid == 0 {
        return; // root reads a mode-000 directory
    }
    let dead = private_socket_dir(&root, uid, 1);
    std::fs::create_dir(&root).unwrap();
    dead_socket_dir(&dead);
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o000)).unwrap();
    let now = std::time::SystemTime::now() + trellis::daemon::socket_sweep::STALE_AFTER * 2;
    let report = trellis::daemon::socket_sweep::sweep(&root, None, now);
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(report.removed, Vec::<std::path::PathBuf>::new());
    assert!(dead.exists());
}

/// #1422: a live owner holds its private directory's lock, which a sweep needs.
#[test]
fn long_data_root_owner_locks_its_private_socket_directory() {
    let temp = tempfile::tempdir().unwrap();
    let paths = SocketPaths::new(&temp.path().join("long-data-root-".repeat(8)));
    let private = paths
        .private_dir()
        .expect("a private socket directory")
        .to_path_buf();
    let owner = SocketOwner::acquire(&paths).unwrap().unwrap();
    let probe = std::fs::File::open(&private).unwrap();
    assert_ne!(
        flock(&probe),
        0,
        "the owner does not hold its directory lock"
    );
    drop(owner);
    assert!(!private.exists());
    assert_eq!(flock(&probe), 0, "the owner kept its directory lock");
}

const ALONE_ENV: &str = "TRELLIS_TEST_HELD_CHILD_ALONE";

/// Whether this process runs only the named test. If not, runs it in one that does: a held
/// child shares every open file of its process, so it would hold its neighbours' too.
fn alone(test: &str) -> bool {
    if std::env::var_os(ALONE_ENV).is_some() {
        return true;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--color", "never"])
        .env(ALONE_ENV, "1")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("test result: ok. 1 passed;"),
        "{test}: {}\n{stdout}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    false
}

/// A child of this process held between its fork and its exec. Until the exec it shares every
/// file that was open at the fork, close-on-exec ones included. Dropping this releases and
/// reaps it.
struct ChildBeforeExec {
    release: Option<io::PipeWriter>,
    starting: Option<thread::JoinHandle<io::Result<std::process::ExitStatus>>>,
}
impl ChildBeforeExec {
    fn start() -> Self {
        use std::io::Read;
        use std::os::fd::AsRawFd;
        use std::os::unix::process::CommandExt;
        let (mut forked, at_fork) = io::pipe().unwrap();
        let (held, release) = io::pipe().unwrap();
        let release_fd = release.as_raw_fd();
        let mut command = std::process::Command::new("/usr/bin/true");
        // Only async-signal-safe calls. The child closes its own copy of the release end, so
        // it also goes on if this process dies.
        unsafe {
            command.pre_exec(move || {
                let mut byte = [0u8];
                libc::close(release_fd);
                libc::write(at_fork.as_raw_fd(), byte.as_ptr().cast(), 1);
                libc::read(held.as_raw_fd(), byte.as_mut_ptr().cast(), 1);
                Ok(())
            });
        }
        let mut child = Self {
            release: Some(release),
            // Starting the child returns only after its exec.
            starting: Some(thread::spawn(move || command.status())),
        };
        if let Err(error) = forked.read_exact(&mut [0]) {
            let started = child.starting.take().unwrap().join();
            panic!("no child was held: {error}; starting it gave {started:?}");
        }
        child
    }
}
impl Drop for ChildBeforeExec {
    fn drop(&mut self) {
        self.release = None;
        if let Some(starting) = self.starting.take() {
            let _ = starting.join();
        }
    }
}

/// #1879: a child the daemon is starting when it stops shares the owner's open lock files
/// until it execs. The owner still releases both locks, so the next owner wins at once.
#[test]
fn an_owner_releases_its_locks_while_a_child_is_being_started() {
    if !alone("daemon_socket::an_owner_releases_its_locks_while_a_child_is_being_started") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let paths = SocketPaths::new(&temp.path().join("child-data-root-".repeat(8)));
    let private = paths.private_dir().unwrap().to_path_buf();
    let owner = SocketOwner::acquire(&paths).unwrap().unwrap();
    let probe = std::fs::File::open(&private).unwrap();
    let child = ChildBeforeExec::start();
    drop(owner);
    let directory = flock(&probe);
    let next = SocketOwner::acquire(&paths).unwrap();
    drop(child);
    assert!(next.is_some(), "the election lock outlived its owner");
    assert_eq!(directory, 0, "the directory lock outlived its owner");
}

/// #1879: so does a sweep, whose lock on a directory would otherwise hold up its next owner.
#[test]
fn a_sweep_releases_its_lock_while_a_child_is_being_started() {
    if !alone("daemon_socket::a_sweep_releases_its_lock_while_a_child_is_being_started") {
        return;
    }
    use trellis::daemon::socket_sweep::{STALE_AFTER, Step, sweep_until};
    let temp = tempfile::Builder::new()
        .prefix("sweep-1879-")
        .tempdir_in("/tmp")
        .unwrap();
    let private = private_socket_dir(temp.path(), unsafe { libc::geteuid() }, 13);
    dead_socket_dir(&private);
    let mut child = None;
    let now = std::time::SystemTime::now() + STALE_AFTER * 2;
    let report = sweep_until(temp.path(), None, now, &mut |step| {
        // The sweep holds the directory's lock here. Out of time, it keeps the directory.
        if step == Step::Unlink {
            child = Some(ChildBeforeExec::start());
        }
        step == Step::Unlink
    });
    let released = flock(&std::fs::File::open(&private).unwrap());
    assert!(child.is_some(), "the sweep never locked the directory");
    assert!(report.removed.is_empty());
    assert_eq!(released, 0, "the directory lock outlived the sweep");
}

/// #1422: a sweep that removes a stale private directory after the owner's
/// create found it, and before the owner read or locked it, does not fail the
/// election: the owner creates the directory again and serves.
#[test]
fn owner_recreates_a_private_dir_a_sweep_removed_during_acquire() {
    use trellis::daemon::socket_sweep::{STALE_AFTER, sweep};
    let temp = tempfile::Builder::new()
        .prefix("sweep-1422-")
        .tempdir_in("/tmp")
        .unwrap();
    let uid = unsafe { libc::geteuid() };
    let mut paths = SocketPaths::new(&temp.path().join("data"));
    let private = private_socket_dir(temp.path(), uid, 10);
    paths.socket = private.join("daemon.sock");
    // A stale private directory a killed owner left behind.
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&private)
        .unwrap();
    let mut swept = Vec::new();
    let owner = SocketOwner::acquire_with_hook(
        &paths,
        Some(&mut |stage| {
            if stage == "private_created" && swept.is_empty() {
                let now = std::time::SystemTime::now() + STALE_AFTER * 2;
                swept = sweep(temp.path(), None, now).removed;
            }
        }),
    )
    .expect("a concurrent sweep failed the election")
    .expect("the election was lost");
    assert_eq!(swept, vec![private.clone()]);
    UnixStream::connect(&paths.socket).expect("the owner serves its recreated directory");
    drop(owner);
    assert!(!private.exists());
}

/// Paths whose private socket directory is `private`, under a fixture root.
fn fixture_private_paths(temp: &tempfile::TempDir, private: &std::path::Path) -> SocketPaths {
    let mut paths = SocketPaths::new(&temp.path().join("data"));
    paths.socket = private.join("daemon.sock");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(private)
        .unwrap();
    paths
}

/// #1422: a sweep that releases the directory lock it held lets a starting
/// owner take it; the owner never waits on the lock without a bound.
#[test]
fn owner_takes_its_private_lock_once_a_sweep_releases_it() {
    let temp = tempfile::Builder::new()
        .prefix("sweep-1422-")
        .tempdir_in("/tmp")
        .unwrap();
    let private = private_socket_dir(temp.path(), unsafe { libc::geteuid() }, 11);
    let paths = fixture_private_paths(&temp, &private);
    let mut sweep_lock = Some(std::fs::File::open(&private).unwrap());
    assert_eq!(flock(sweep_lock.as_ref().unwrap()), 0);
    let owner = SocketOwner::acquire_with_hook(
        &paths,
        Some(&mut |stage| {
            if stage == "private_lock_busy" {
                sweep_lock = None; // the sweep finishes with this directory
            }
        }),
    )
    .unwrap()
    .unwrap();
    assert!(sweep_lock.is_none(), "the owner never met the held lock");
    let probe = std::fs::File::open(&private).unwrap();
    assert_ne!(
        flock(&probe),
        0,
        "the owner does not hold its directory lock"
    );
    UnixStream::connect(&paths.socket).expect("the owner serves");
    drop(owner);
    assert!(!private.exists());
}

/// #1422: a real sweep paused after its unlink budget check, before it removes
/// anything, holds the directory lock while an owner for that directory starts.
/// The owner's bounded wait ends in a retryable `ResourceBusy` without
/// publishing a socket, so the resumed sweep removes nothing live; the next
/// start serves and keeps its socket.
#[test]
fn owner_never_publishes_where_a_paused_sweep_can_remove_it() {
    use trellis::daemon::socket_sweep::{STALE_AFTER, Step, sweep_until};
    let temp = tempfile::Builder::new()
        .prefix("sweep-1422-")
        .tempdir_in("/tmp")
        .unwrap();
    let private = private_socket_dir(temp.path(), unsafe { libc::geteuid() }, 12);
    let paths = fixture_private_paths(&temp, &private);
    dead_socket(&paths.socket); // a killed owner's socket
    let now = std::time::SystemTime::now() + STALE_AFTER * 2;
    let mut outcome = None;
    let report = sweep_until(temp.path(), None, now, &mut |step| {
        if step == Step::Unlink && outcome.is_none() {
            let (sender, receiver) = std::sync::mpsc::channel();
            let acquiring = paths.clone();
            thread::spawn(move || {
                let mut busy = false;
                let owner = SocketOwner::acquire_with_hook(
                    &acquiring,
                    Some(&mut |stage| busy |= stage == "private_lock_busy"),
                );
                let _ = sender.send((busy, owner));
            });
            outcome = Some(
                receiver
                    .recv_timeout(trellis::testing::HANG_BACKSTOP)
                    .expect("the owner blocked on the sweep's directory lock"),
            );
        }
        false // the sweep resumes past its budget check
    });
    let (busy, owner) = outcome.expect("the sweep never reached its unlink");
    assert!(busy, "the owner never met the sweep's lock");
    if let Ok(Some(_)) = &owner {
        UnixStream::connect(&paths.socket)
            .expect("the resumed sweep removed the owner's live socket");
    }
    let error = owner
        .err()
        .expect("the owner bound without its directory lock");
    assert_eq!(error.kind(), io::ErrorKind::ResourceBusy, "{error}");
    assert_eq!(report.removed, vec![private.clone()]);
    let owner = SocketOwner::acquire(&paths).unwrap().unwrap();
    UnixStream::connect(&paths.socket).expect("the next start serves");
    drop(owner);
    assert!(!private.exists());
}

/// #1422: a sweep whose budget expires between two removals takes no further
/// destructive step.
#[test]
fn socket_sweep_stops_between_removals_when_its_budget_expires() {
    use trellis::daemon::socket_sweep::{STALE_AFTER, Step, sweep_until};
    let now = std::time::SystemTime::now() + STALE_AFTER * 2;
    let uid = unsafe { libc::geteuid() };
    for (expire_at, sockets_left) in [(Step::Unlink, 1), (Step::Rmdir, 0)] {
        let temp = tempfile::Builder::new()
            .prefix("sweep-1422-")
            .tempdir_in("/tmp")
            .unwrap();
        let dir = private_socket_dir(temp.path(), uid, 13);
        std::fs::create_dir(&dir).unwrap();
        for name in ["a.sock", "b.sock"] {
            dead_socket(&dir.join(name));
        }
        // Expire once the first removal of `expire_at`'s kind has been allowed.
        let mut seen = 0;
        let report = sweep_until(temp.path(), None, now, &mut |step| {
            if step == expire_at {
                seen += 1;
            }
            match expire_at {
                Step::Unlink => seen > 1,
                _ => seen > 0,
            }
        });
        assert!(report.removed.is_empty(), "{expire_at:?}");
        assert!(dir.exists(), "{expire_at:?}: the directory was removed");
        assert_eq!(
            std::fs::read_dir(&dir).unwrap().count(),
            sockets_left,
            "{expire_at:?}"
        );
    }
}
