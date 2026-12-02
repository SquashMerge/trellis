//! Startup sweep of this user's dead private socket directories (#1422).
//!
//! A long data root binds its socket in `<root>/trellis-<uid>-<32 hex>`
//! ([`super::SocketPaths`]). A killed daemon leaves that directory behind, so the
//! elected daemon removes the ones nobody can be using. A directory is removed
//! only when all of these hold:
//!
//! - it is a real directory (not a symlink) owned by this uid, with this uid's name;
//! - it is not the sweeping daemon's own directory;
//! - no owner holds its directory lock (`SocketOwner` keeps one for its lifetime);
//! - neither it nor any entry has changed for more than [`STALE_AFTER`];
//! - it is empty, or it holds only Unix sockets that each refuse a connection
//!   (`ECONNREFUSED` or `ENOENT`).
//!
//! Anything else is kept. Every error keeps the directory. The daemon runs the
//! sweep on its own thread, off the readiness path, and the sweep takes no new
//! step after its [`BUDGET`], so it can neither fail nor delay startup.
use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

/// A directory, or any entry in it, changed more recently than this is kept.
pub const STALE_AFTER: Duration = Duration::from_secs(60 * 60);
/// The sweep takes no new step (a candidate, a probe, a removal) after this long.
pub const BUDGET: Duration = Duration::from_secs(1);
/// A private socket directory holds one socket; one holding more is kept.
const MAX_ENTRIES: usize = 8;

/// What one sweep did, for tests; the daemon ignores it.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SweepReport {
    /// The removed directories, in the order they were removed.
    pub removed: Vec<PathBuf>,
}

/// Sweep `root` for this uid's dead private socket directories, never removing
/// `own`. `now` is the reference time for [`STALE_AFTER`].
pub fn sweep(root: &Path, own: Option<&Path>, now: SystemTime) -> SweepReport {
    let deadline = Instant::now() + BUDGET;
    sweep_until(root, own, now, &mut |_| Instant::now() >= deadline)
}

/// A step the sweep checks its budget before taking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Candidate,
    Probe,
    Unlink,
    Rmdir,
}

/// [`sweep`] with the budget as a predicate checked before every step, so a
/// test can expire it between two removals.
#[doc(hidden)]
pub fn sweep_until(
    root: &Path,
    own: Option<&Path>,
    now: SystemTime,
    expired: &mut dyn FnMut(Step) -> bool,
) -> SweepReport {
    let uid = unsafe { libc::geteuid() };
    let prefix = format!("trellis-{uid}-");
    let mut report = SweepReport::default();
    let Ok(entries) = fs::read_dir(root) else {
        return report;
    };
    for entry in entries {
        if expired(Step::Candidate) {
            break;
        }
        let Ok(entry) = entry else {
            continue;
        };
        let name = entry.file_name();
        if !private_name(&name, &prefix) {
            continue;
        }
        let dir = root.join(&name);
        if own == Some(dir.as_path()) {
            continue;
        }
        if remove_if_dead(&dir, uid, now, expired) {
            report.removed.push(dir);
        }
    }
    report
}

/// `trellis-<uid>-` followed by exactly 32 lowercase hex digits.
fn private_name(name: &OsStr, prefix: &str) -> bool {
    name.to_str()
        .and_then(|name| name.strip_prefix(prefix))
        .is_some_and(|hash| {
            hash.len() == 32
                && hash
                    .bytes()
                    .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        })
}

/// Remove `dir` when every rule in the module comment holds; any error keeps it.
fn remove_if_dead(
    dir: &Path,
    uid: libc::uid_t,
    now: SystemTime,
    expired: &mut dyn FnMut(Step) -> bool,
) -> bool {
    let Ok(named) = fs::symlink_metadata(dir) else {
        return false;
    };
    if !named.is_dir() || named.file_type().is_symlink() || named.uid() != uid {
        return false;
    }
    // A live owner holds this lock for its lifetime, and an owner that is
    // creating the directory takes it before it binds. Holding it here means
    // no Trellis owner can bind into the directory while it is checked and
    // removed; a busy lock keeps the directory. Every destructive step below
    // runs under this lock and checks the budget first; an owner that meets
    // the lock waits boundedly and never binds without it.
    let Ok(lock) = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(dir)
    else {
        return false;
    };
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return false;
    }
    // The locked directory must still be the one at this name: a sweep that
    // removed it first lets an owner create a new one in its place.
    let (Ok(locked), Ok(named)) = (lock.metadata(), fs::symlink_metadata(dir)) else {
        return false;
    };
    if (locked.dev(), locked.ino()) != (named.dev(), named.ino()) || !stale(&named, now) {
        return false;
    }
    let Some(sockets) = dead_sockets(dir, now, expired) else {
        return false;
    };
    for socket in &sockets {
        if expired(Step::Unlink) {
            return false;
        }
        let _ = fs::remove_file(socket);
    }
    if expired(Step::Rmdir) {
        return false;
    }
    // Fails, and keeps the directory, if anything new appeared in it.
    let removed = fs::remove_dir(dir).is_ok();
    drop(lock);
    removed
}

/// The directory's entries when each is an old socket that refuses a
/// connection; `None` keeps the directory.
fn dead_sockets(
    dir: &Path,
    now: SystemTime,
    expired: &mut dyn FnMut(Step) -> bool,
) -> Option<Vec<PathBuf>> {
    let mut sockets = Vec::new();
    for entry in fs::read_dir(dir).ok()? {
        let path = entry.ok()?.path();
        if sockets.len() == MAX_ENTRIES {
            return None;
        }
        let metadata = fs::symlink_metadata(&path).ok()?;
        if !metadata.file_type().is_socket() || !stale(&metadata, now) {
            return None;
        }
        sockets.push(path);
    }
    sockets
        .iter()
        .all(|socket| !expired(Step::Probe) && refuses_connection(socket))
        .then_some(sockets)
}

/// Unchanged for more than [`STALE_AFTER`]; a time in the future is young.
fn stale(metadata: &fs::Metadata, now: SystemTime) -> bool {
    metadata
        .modified()
        .ok()
        .and_then(|modified| now.duration_since(modified).ok())
        .is_some_and(|age| age > STALE_AFTER)
}

/// A non-blocking connect, so a live listener with a full backlog cannot stall
/// the sweep: only `ECONNREFUSED` or `ENOENT` proves that nobody is listening.
fn refuses_connection(path: &Path) -> bool {
    let bytes = path.as_os_str().as_encoded_bytes();
    let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    if bytes.is_empty() || bytes.len() >= address.sun_path.len() || bytes.contains(&0) {
        return false;
    }
    address.sun_family = libc::AF_UNIX as libc::sa_family_t;
    for (slot, byte) in address.sun_path.iter_mut().zip(bytes) {
        *slot = *byte as libc::c_char;
    }
    let length = std::mem::offset_of!(libc::sockaddr_un, sun_path) + bytes.len() + 1;
    let raw = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0) };
    if raw < 0 {
        return false;
    }
    let socket = unsafe { OwnedFd::from_raw_fd(raw) };
    let fd = socket.as_raw_fd();
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0
        || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0
        || unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } < 0
    {
        return false;
    }
    let connected = unsafe {
        libc::connect(
            fd,
            (&raw const address).cast::<libc::sockaddr>(),
            length as libc::socklen_t,
        )
    };
    if connected == 0 {
        return false;
    }
    matches!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::ECONNREFUSED | libc::ENOENT)
    )
}
