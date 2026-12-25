//! Per-user daemon election and private Unix socket ownership.
#[cfg(feature = "test-support")]
pub mod causal_witness;
pub mod client;
pub mod hook_turn;
pub mod protocol;
pub mod registry;
pub mod search;
pub mod search_fill;
pub mod search_head;
pub mod search_startup;
pub mod shutdown_read;
pub mod socket_sweep;
pub mod view_request;

use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::io::AsRawFd;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Where a long data root's private socket directory lives, and where the
/// elected daemon sweeps dead ones ([`socket_sweep`]).
pub const PRIVATE_SOCKET_ROOT: &str = "/tmp";
/// How long an owner retries its private directory's lock while another
/// daemon's sweep holds it, before its election fails as retryable
/// `ResourceBusy`: past that sweep's whole budget.
pub const PRIVATE_LOCK_WAIT: Duration = Duration::from_secs(2 * socket_sweep::BUDGET.as_secs());
const PRIVATE_LOCK_RETRY: Duration = Duration::from_millis(10);

/// A file whose `flock` this process holds, released when dropped. It unlocks explicitly:
/// closing is not enough while a child is being started, because until its exec the child
/// shares the open file, close-on-exec or not, and with it the lock (#1879). The close that
/// follows is the fallback if the unlock fails.
pub(crate) struct HeldLock(File);

impl HeldLock {
    /// Takes the exclusive lock, or fails at once with `WouldBlock` when another holds it.
    pub(crate) fn acquire(file: File) -> io::Result<Self> {
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            Ok(Self(file))
        } else {
            Err(io::Error::last_os_error())
        }
    }
}

impl Drop for HeldLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

#[derive(Debug, Clone)]
pub struct SocketPaths {
    pub run: PathBuf,
    pub lock: PathBuf,
    pub socket: PathBuf,
}

impl SocketPaths {
    pub fn new(data_dir: &Path) -> Self {
        let run = data_dir.join("run");
        let normal = run.join("daemon.sock");
        // sockaddr_un has a platform-fixed path bound (104 bytes on Darwin).
        // Only long private data roots use a separate deterministic private
        // directory. The hash qualifies the full data root and the user ID;
        // the election lock remains in the original per-user run directory.
        #[cfg(target_os = "macos")]
        const MAX_SOCKET_PATH: usize = 103;
        #[cfg(not(target_os = "macos"))]
        const MAX_SOCKET_PATH: usize = 107;
        let socket = if normal.as_os_str().as_encoded_bytes().len() <= MAX_SOCKET_PATH {
            normal
        } else {
            let mut digest = Sha256::new();
            digest.update(data_dir.as_os_str().as_encoded_bytes());
            digest.update(unsafe { libc::geteuid() }.to_be_bytes());
            let digest = digest.finalize();
            let name = format!(
                "trellis-{}-{}",
                unsafe { libc::geteuid() },
                hex::encode(&digest[..16])
            );
            Path::new(PRIVATE_SOCKET_ROOT)
                .join(name)
                .join("daemon.sock")
        };
        Self {
            lock: run.join("daemon.lock"),
            socket,
            run,
        }
    }

    fn prepare(&self) -> io::Result<()> {
        // Existing system ancestors are not managed by Trellis. Create each missing
        // component privately, even when the data directory itself is not present.
        let mut missing = Vec::new();
        let mut ancestor = self.run.as_path();
        while !ancestor.exists() {
            missing.push(ancestor.to_path_buf());
            ancestor = ancestor.parent().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "daemon directory has no ancestor",
                )
            })?;
        }
        let metadata = fs::symlink_metadata(ancestor)?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "unsafe daemon ancestor",
            ));
        }
        for dir in missing.iter().rev() {
            match fs::DirBuilder::new().mode(0o700).create(dir) {
                Ok(()) => (),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
                Err(error) => return Err(error),
            }
        }
        for dir in [self.run.parent().unwrap(), self.run.as_path()] {
            let metadata = fs::symlink_metadata(dir)?;
            if !metadata.is_dir()
                || metadata.file_type().is_symlink()
                || metadata.uid() != unsafe { libc::geteuid() }
                || metadata.mode() & 0o077 != 0
            {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "unsafe daemon directory",
                ));
            }
        }
        Ok(())
    }

    /// The private socket directory, when this data root is too long for the
    /// socket to live in its run directory.
    pub fn private_dir(&self) -> Option<&Path> {
        self.socket
            .parent()
            .filter(|parent| *parent != self.run.as_path())
    }

    /// The private socket directory a long data root uses, created under the
    /// election lock. Only the lock holder creates or removes it, so a losing
    /// candidate never binds into a directory its predecessor just removed.
    /// The returned descriptor holds the directory's lock, which keeps another
    /// daemon's startup sweep out of it (#1422): the owner removes the old
    /// socket, binds and publishes only under that lock.
    fn prepare_private(
        &self,
        mut hook: Option<&mut dyn FnMut(&'static str)>,
    ) -> io::Result<Option<(PathBuf, HeldLock)>> {
        let Some(private) = self.private_dir() else {
            return Ok(None);
        };
        let mut busy_until = None;
        // A sweep removes only a stale directory, so it can remove one that
        // already existed here at any point before this lock is held, but never
        // one this loop just created. Each disappearance retries; the attempt
        // after one creates a fresh directory, so three suffice.
        let mut disappeared = 0;
        while disappeared < 3 {
            match fs::DirBuilder::new().mode(0o700).create(private) {
                Ok(()) => (),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
                Err(error) => return Err(error),
            }
            if let Some(hook) = hook.as_mut() {
                hook("private_created");
            }
            let metadata = match fs::symlink_metadata(private) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    disappeared += 1;
                    continue;
                }
                Err(error) => return Err(error),
            };
            if !metadata.is_dir()
                || metadata.file_type().is_symlink()
                || metadata.uid() != unsafe { libc::geteuid() }
                || metadata.mode() & 0o777 != 0o700
            {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "unsafe private socket directory",
                ));
            }
            let lock = match OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
                .open(private)
            {
                Ok(lock) => lock,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    disappeared += 1;
                    continue;
                }
                Err(error) => return Err(error),
            };
            let locked = lock.metadata()?;
            let lock = match HeldLock::acquire(lock) {
                Ok(lock) => Some(lock),
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) =>
                {
                    None
                }
                Err(error) => return Err(error),
            };
            let Some(lock) = lock else {
                if let Some(hook) = hook.as_mut() {
                    hook("private_lock_busy");
                }
                // Only another process's sweep holds this lock (this daemon
                // holds the election), and the lock is the only signal it
                // publishes, so contention is retried on a short poll. A
                // sweep that still holds it after the wait is stalled; the
                // owner never binds without the lock, so the election fails
                // as retryable `ResourceBusy` and the next start retries.
                let until = *busy_until.get_or_insert_with(|| Instant::now() + PRIVATE_LOCK_WAIT);
                if Instant::now() >= until {
                    return Err(io::Error::new(
                        io::ErrorKind::ResourceBusy,
                        "private socket directory busy: another daemon's sweep holds its lock",
                    ));
                }
                std::thread::sleep(PRIVATE_LOCK_RETRY);
                continue;
            };
            match fs::symlink_metadata(private) {
                Ok(named) if (named.dev(), named.ino()) == (locked.dev(), locked.ino()) => {
                    return Ok(Some((private.to_path_buf(), lock)));
                }
                Ok(_) => disappeared += 1,
                Err(error) if error.kind() == io::ErrorKind::NotFound => disappeared += 1,
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::other(
            "private socket directory kept disappearing",
        ))
    }
}

pub struct SocketOwner {
    listener: UnixListener,
    socket: PathBuf,
    inode: u64,
    // Dropped after the cleanup in `Drop`, in this order: once the election lock is
    // released, a successor can win, so it goes last.
    /// The long-data-root socket directory, removed with the socket (#1338),
    /// and the lock on it, held until after that removal (#1422).
    private_dir: Option<(PathBuf, HeldLock)>,
    _lock: HeldLock,
}

impl SocketOwner {
    /// Only the elected lock holder is allowed to clear a crashed owner's socket.
    pub fn acquire(paths: &SocketPaths) -> io::Result<Option<Self>> {
        Self::acquire_with_hook(paths, None)
    }

    /// Hook for deterministic interleaving tests: `private_created` runs
    /// after each attempt to create the private socket directory.
    #[doc(hidden)]
    pub fn acquire_with_hook(
        paths: &SocketPaths,
        hook: Option<&mut dyn FnMut(&'static str)>,
    ) -> io::Result<Option<Self>> {
        paths.prepare()?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&paths.lock)?;
        let metadata = lock.metadata()?;
        let named = fs::symlink_metadata(&paths.lock)?;
        if !metadata.is_file()
            || metadata.uid() != unsafe { libc::geteuid() }
            || metadata.mode() & 0o777 != 0o600
            || metadata.nlink() != 1
            || (metadata.dev(), metadata.ino()) != (named.dev(), named.ino())
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "unsafe daemon lock",
            ));
        }
        let lock = match HeldLock::acquire(lock) {
            Ok(lock) => lock,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(None),
            Err(error) => return Err(error),
        };
        let private_dir = paths.prepare_private(hook)?;
        match fs::symlink_metadata(&paths.socket) {
            Ok(metadata) if metadata.file_type().is_socket() => fs::remove_file(&paths.socket)?,
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "unsafe daemon socket",
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
        }
        let listener = UnixListener::bind(&paths.socket)?;
        fs::set_permissions(&paths.socket, fs::Permissions::from_mode(0o600))?;
        let inode = fs::symlink_metadata(&paths.socket)?.ino();
        Ok(Some(Self {
            listener,
            socket: paths.socket.clone(),
            inode,
            private_dir,
            _lock: lock,
        }))
    }

    pub fn listener(&self) -> &UnixListener {
        &self.listener
    }
}

impl Drop for SocketOwner {
    fn drop(&mut self) {
        if fs::symlink_metadata(&self.socket)
            .is_ok_and(|metadata| metadata.file_type().is_socket() && metadata.ino() == self.inode)
        {
            let _ = fs::remove_file(&self.socket);
        }
        // Still under both locks, which drop after this body. Only an
        // empty directory is removed: one holding another socket stays.
        if let Some((private_dir, _lock)) = &self.private_dir {
            let _ = fs::remove_dir(private_dir);
        }
    }
}

/// Drive idle release while a daemon owns the registry. The caller retains its
/// socket/listener guard and closes control connections when this returns.
/// Polling also observes work draining after an expired deadline without
/// resetting either clock. The command entry point wires this into its task.
pub async fn run_idle_lifecycle(
    registry: std::sync::Arc<tokio::sync::Mutex<registry::CheckoutRegistry>>,
) -> Result<(), registry::SelectionError> {
    // Event-driven (Decision 0009 §5): sleep until the next policy deadline
    // unless a client change, a retirement, drained work or a released lease
    // signals first. A signal sent while advancing is kept as a permit.
    let signal = registry.lock().await.lifecycle_signal();
    loop {
        let now = std::time::Instant::now();
        let tick = {
            let mut registry = registry.lock().await;
            let tick = registry.advance(now)?;
            (tick.exit, registry.next_lifecycle_deadline(now))
        };
        let (exit, deadline) = tick;
        if exit {
            return Ok(());
        }
        match deadline {
            Some(deadline) => {
                tokio::select! {
                    () = signal.notified() => {}
                    () = tokio::time::sleep_until(deadline.into()) => {}
                }
            }
            None => signal.notified().await,
        }
    }
}

/// Observe token data and identity through the same checked descriptor.
fn checked_token(path: &Path) -> anyhow::Result<(String, (u64, u64))> {
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    anyhow::ensure!(
        metadata.is_file()
            && metadata.mode() & 0o777 == 0o600
            && metadata.uid() == unsafe { libc::geteuid() }
            && metadata.nlink() == 1,
        "insecure token file"
    );
    let mut token = String::new();
    file.by_ref().take(65).read_to_string(&mut token)?;
    anyhow::ensure!(crate::auth::valid_token(&token), "invalid token file");
    Ok((token, (metadata.dev(), metadata.ino())))
}

fn check_token_path(path: &Path, inode: (u64, u64)) -> anyhow::Result<()> {
    let named = fs::symlink_metadata(path)?;
    anyhow::ensure!(
        named.is_file() && !named.file_type().is_symlink() && (named.dev(), named.ino()) == inode,
        "serve token file identity changed"
    );
    Ok(())
}

/// Browser HTTP is absent until explicit serve registration succeeds. The
/// provisioner belongs to the elected daemon, not a checkout attachment.
pub struct BrowserProvisioner {
    listener: Option<tokio::net::TcpListener>,
    browser: Option<crate::http::ProvisionedBrowser>,
    requested_bind: Option<std::net::SocketAddr>,
    token_path: Option<PathBuf>,
    token_inode: Option<(u64, u64)>,
    token: Option<String>,
    effective_address: Option<std::net::SocketAddr>,
    closed: std::sync::Arc<std::sync::atomic::AtomicBool>,
    task: Option<tokio::task::JoinHandle<anyhow::Result<()>>>,
}

impl Default for BrowserProvisioner {
    fn default() -> Self {
        Self::new()
    }
}

impl BrowserProvisioner {
    pub fn new() -> Self {
        Self {
            listener: None,
            browser: None,
            requested_bind: None,
            token_path: None,
            token_inode: None,
            token: None,
            effective_address: None,
            closed: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            task: None,
        }
    }

    pub fn address(&self) -> Option<std::net::SocketAddr> {
        if self.closed.load(std::sync::atomic::Ordering::Acquire) {
            None
        } else {
            self.effective_address
        }
    }

    pub fn router(&self) -> Option<axum::Router> {
        self.browser
            .clone()
            .map(crate::http::ProvisionedBrowser::router)
    }

    /// Call under the daemon's provisioning mutex. All conflicts are checked
    /// before touching registration, listener or another checkout's settings.
    pub async fn register_serve(
        &mut self,
        registry: &std::sync::Arc<tokio::sync::Mutex<registry::CheckoutRegistry>>,
        identity: &crate::store::topology::WorkspaceIdentity,
        options: registry::CheckoutOptions,
        bind: std::net::SocketAddr,
        token_file: &Path,
    ) -> anyhow::Result<std::net::SocketAddr> {
        self.register_serve_with_hook(registry, identity, options, bind, token_file, None)
            .await
    }

    /// Hook for deterministic boundary tests; every stage runs under the
    /// registry guard.
    #[doc(hidden)]
    pub async fn register_serve_with_hook(
        &mut self,
        registry: &std::sync::Arc<tokio::sync::Mutex<registry::CheckoutRegistry>>,
        identity: &crate::store::topology::WorkspaceIdentity,
        options: registry::CheckoutOptions,
        bind: std::net::SocketAddr,
        token_file: &Path,
        mut hook: Option<&mut dyn FnMut(&'static str)>,
    ) -> anyhow::Result<std::net::SocketAddr> {
        anyhow::ensure!(
            bind.ip().is_loopback(),
            "only loopback bind addresses are supported"
        );
        let parent = token_file
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let file = token_file
            .file_name()
            .ok_or_else(|| anyhow::anyhow!("token file needs a name"))?;
        let token_path = parent.canonicalize()?.join(file);
        // One guard covers the conflict check, the configuration build, binding,
        // token creation and the in-place publication (Decision 0009 §6). The
        // daemon's provisioning mutex serializes serve registrations, so no
        // other registration can win between these steps. Nothing waits for a
        // checkout's index work.
        let mut checked = registry.lock().await;
        checked
            .can_register(identity, &options)
            .map_err(|error| anyhow::anyhow!("{}", error.reason()))?;
        let config = checked.registration_config(identity, &options)?;
        // The same successful guard covers validation, binding, token creation
        // and registration; no other attachment can win between these steps.
        if let Some(hook) = hook.as_mut() {
            hook("validated");
        }
        if let Some(original) = self.requested_bind {
            anyhow::ensure!(self.address().is_some(), "browser listener closed");
            anyhow::ensure!(
                bind == original,
                "serve bind conflicts with running listener"
            );
            anyhow::ensure!(
                self.token_path.as_ref() == Some(&token_path),
                "serve token file conflicts with running listener"
            );
            let (token, inode) = checked_token(&token_path)?;
            if let Some(hook) = hook.as_mut() {
                hook("token_observed");
            }
            check_token_path(&token_path, inode)?;
            anyhow::ensure!(
                self.token_inode == Some(inode),
                "serve token file identity changed"
            );
            anyhow::ensure!(
                self.token.as_ref() == Some(&token),
                "serve token contents changed"
            );
            checked.register_in_place(identity, options, config)?;
            return self
                .address()
                .ok_or_else(|| anyhow::anyhow!("browser listener closed"));
        }
        let listener = tokio::net::TcpListener::bind(bind).await?;
        let address = listener.local_addr()?;
        crate::auth::load_or_create_token(&token_path)?;
        let (token, inode) = checked_token(&token_path)?;
        if let Some(hook) = hook.as_mut() {
            hook("token_observed");
        }
        check_token_path(&token_path, inode)?;
        let browser =
            crate::http::ProvisionedBrowser::new(registry.clone(), token.clone(), address)?;
        checked.register_in_place(identity, options, config)?;
        self.listener = Some(listener);
        self.effective_address = Some(address);
        self.browser = Some(browser);
        self.requested_bind = Some(bind);
        self.token_path = Some(token_path);
        self.token_inode = Some(inode);
        self.token = Some(token);
        Ok(address)
    }

    pub fn start_owned(
        &mut self,
        shutdown: tokio::sync::watch::Receiver<bool>,
    ) -> anyhow::Result<()> {
        self.task = Some(self.spawn_with_shutdown(shutdown)?);
        Ok(())
    }

    pub async fn finish_owned(&mut self) -> anyhow::Result<()> {
        if let Some(task) = self.task.take() {
            task.await??;
        }
        Ok(())
    }

    /// Start serving without consuming the provisioner. New explicit serve
    /// registrations can still compare against its retained bind and token.
    /// The elected socket owner drives the only lifecycle clock. Browser
    /// hosting observes its shutdown signal instead of advancing the same
    /// registry independently.
    pub fn spawn_with_shutdown(
        &mut self,
        mut shutdown: tokio::sync::watch::Receiver<bool>,
    ) -> anyhow::Result<tokio::task::JoinHandle<anyhow::Result<()>>> {
        let listener = self
            .listener
            .take()
            .ok_or_else(|| anyhow::anyhow!("browser not provisioned"))?;
        let browser = self
            .browser
            .clone()
            .ok_or_else(|| anyhow::anyhow!("browser not provisioned"))?;
        let closed = self.closed.clone();
        Ok(tokio::spawn(async move {
            let result = axum::serve(listener, browser.router())
                .with_graceful_shutdown(async move {
                    while !*shutdown.borrow() && shutdown.changed().await.is_ok() {}
                })
                .await
                .map_err(anyhow::Error::from);
            closed.store(true, std::sync::atomic::Ordering::Release);
            result
        }))
    }
}
