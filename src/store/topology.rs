//! Verified filesystem identities and lock primitives for the fixed storage topology.
use anyhow::{Context, Result, bail, ensure};
use directories::ProjectDirs;
use sha2::{Digest, Sha256};
use std::os::unix::{
    fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    io::AsRawFd,
};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use uuid::Uuid;

mod common_dir;

#[derive(Debug)]
pub struct IndexNotReady(&'static str);
impl IndexNotReady {
    pub(crate) fn new(reason: &'static str) -> Self {
        Self(reason)
    }
}
impl std::fmt::Display for IndexNotReady {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "index_not_ready: {}", self.0)
    }
}
impl std::error::Error for IndexNotReady {}

fn owner() -> u32 {
    unsafe { libc::geteuid() }
}
fn metadata(path: &Path) -> Result<fs::Metadata> {
    fs::symlink_metadata(path).with_context(|| format!("inspect {}", path.display()))
}
fn private_dir(path: &Path) -> Result<()> {
    let m = metadata(path)?;
    ensure!(
        m.is_dir() && !m.file_type().is_symlink() && m.uid() == owner() && m.mode() & 0o077 == 0,
        "unsafe managed directory: {}",
        path.display()
    );
    Ok(())
}
fn private_file(path: &Path, file: &File) -> Result<()> {
    let m = file.metadata()?;
    let named = metadata(path)?;
    ensure!(
        m.is_file()
            && m.uid() == owner()
            && m.mode() & 0o777 == 0o600
            && m.nlink() == 1
            && named.is_file()
            && !named.file_type().is_symlink()
            && (m.dev(), m.ino()) == (named.dev(), named.ino()),
        "unsafe managed file: {}",
        path.display()
    );
    Ok(())
}
fn open_file_readonly(path: &Path) -> Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    private_file(path, &file)?;
    Ok(file)
}
fn open_file(path: &Path, create: bool) -> Result<File> {
    let mut o = OpenOptions::new();
    o.read(true)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    if create {
        o.create(true);
    }
    let f = o.open(path)?;
    private_file(path, &f)?;
    Ok(f)
}
fn sync_directory(path: &Path) -> Result<()> {
    File::open(path)?
        .sync_all()
        .with_context(|| format!("sync {}", path.display()))
}
fn make_private(path: &Path) -> Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => sync_directory(path.parent().context("directory has no parent")?)?,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.into()),
    }
    private_dir(path)
}
fn managed_tree(path: &Path) -> Result<()> {
    // Existing system ancestors are not ours; each newly created component is private.
    let mut missing = vec![];
    let mut at = path;
    while fs::symlink_metadata(at).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
        missing.push(at.to_owned());
        at = at.parent().context("no existing ancestor")?;
    }
    ensure!(
        !metadata(at)?.file_type().is_symlink() && metadata(at)?.is_dir(),
        "unsafe ancestor: {}",
        at.display()
    );
    for p in missing.iter().rev() {
        make_private(p)?;
    }
    private_dir(path)
}

#[derive(Clone, Debug)]
pub struct TopologyRoots {
    pub cache: PathBuf,
    pub data: PathBuf,
}
impl TopologyRoots {
    pub fn production() -> Result<Self> {
        let dirs = ProjectDirs::from("dev", "squashmerge", "trellis")
            .context("ProjectDirs unavailable")?;
        Ok(Self {
            cache: dirs.cache_dir().to_owned(),
            data: dirs.data_local_dir().to_owned(),
        })
    }
    /// Only integration fixtures may inject isolated roots; production uses `production`.
    pub fn isolated_for_tests(cache: PathBuf, data: PathBuf) -> Self {
        Self { cache, data }
    }
    pub fn index_dir(&self, identity: &WorkspaceIdentity) -> PathBuf {
        self.cache.join("indexes").join(&identity.root_key)
    }
    /// Private producer state of one checkout (`<cache>/producers/<root-key>`),
    /// keyed like its index. Path only; `producer::state` creates it lazily.
    pub fn producer_state_dir(&self, identity: &WorkspaceIdentity) -> PathBuf {
        self.cache.join("producers").join(&identity.root_key)
    }
    pub fn index_use_lock(&self, identity: &WorkspaceIdentity) -> PathBuf {
        self.cache
            .join("indexes")
            .join(format!("{}.lock", identity.root_key))
    }
    pub fn index_db(&self, identity: &WorkspaceIdentity) -> PathBuf {
        self.index_dir(identity).join("index.db")
    }
    pub fn vectors_db(&self) -> PathBuf {
        self.cache.join("vectors.db")
    }
    /// Prepare only the machine-wide cache, without opening a checkout index.
    pub fn prepare_vectors(&self) -> Result<()> {
        managed_tree(&self.cache)
    }
    pub fn requests_db(&self, identity: &WorkspaceIdentity) -> PathBuf {
        self.index_dir(identity).join("requests.db")
    }
    pub fn reject_root_overlap(&self, identity: &WorkspaceIdentity) -> Result<()> {
        let cache = resolve_existing_ancestor(&self.cache)?;
        let data = resolve_existing_ancestor(&self.data)?;
        ensure!(
            !overlaps(&identity.root, &cache) && !overlaps(&identity.root, &data),
            "workspace root overlaps fixed topology"
        );
        Ok(())
    }
    pub fn prepare_index(&self, identity: &WorkspaceIdentity) -> Result<()> {
        self.reject_root_overlap(identity)?;
        managed_tree(&self.cache)?;
        make_private(&self.cache.join("indexes"))?;
        make_private(&self.index_dir(identity))
    }
    /// Provision directory and use lock during Store activation only.
    pub fn index_use(&self, identity: &WorkspaceIdentity) -> Result<UseGuard> {
        self.prepare_index(identity)?;
        UseGuard::acquire(&self.index_use_lock(identity), false, true)
    }
    pub fn index_use_existing(&self, identity: &WorkspaceIdentity) -> Result<UseGuard> {
        self.index_use_existing_with_wait(identity, true)
    }
    /// Status may hold the existing shared use lock, but must never wait for a
    /// writer or create an index/lock pathname merely to report current state.
    pub fn index_use_existing_readonly(&self, identity: &WorkspaceIdentity) -> Result<UseGuard> {
        identity.verify_readonly()?;
        self.reject_root_overlap(identity)?;
        for path in [
            &self.cache,
            &self.cache.join("indexes"),
            &self.index_dir(identity),
        ] {
            private_dir(path)?;
        }
        UseGuard::acquire_existing_readonly(&self.index_use_lock(identity)).map_err(|error| {
            if error.is::<StorageBusy>() {
                error
            } else {
                error.context("incompatible_index: missing or unsafe use lock")
            }
        })
    }
    /// Inspect existing scratch topology without reacquiring the writer's use lock.
    pub(super) fn existing_index_dir(&self, identity: &WorkspaceIdentity) -> Result<PathBuf> {
        identity.verify()?;
        self.reject_root_overlap(identity)?;
        let directory = self.index_dir(identity);
        for path in [&self.cache, &self.cache.join("indexes"), &directory] {
            private_dir(path)?;
        }
        Ok(directory)
    }
    fn index_use_existing_with_wait(
        &self,
        identity: &WorkspaceIdentity,
        nonblocking: bool,
    ) -> Result<UseGuard> {
        self.existing_index_dir(identity)?;
        UseGuard::acquire_existing(&self.index_use_lock(identity), false, nonblocking).map_err(
            |error| {
                if error.is::<StorageBusy>() {
                    error
                } else {
                    error.context("incompatible_index: missing or unsafe use lock")
                }
            },
        )
    }
    /// Root-loss queue transitions still require the existing protected index directory.
    /// They cannot use the root pathname, which now names a different inode or is absent.
    pub(crate) fn index_use_existing_without_root(
        &self,
        identity: &WorkspaceIdentity,
    ) -> Result<UseGuard> {
        for path in [
            &self.cache,
            &self.cache.join("indexes"),
            &self.index_dir(identity),
        ] {
            private_dir(path)?;
        }
        UseGuard::acquire_existing(&self.index_use_lock(identity), false, true)
    }
    /// Exceptional index replacement starts only after every protected handle closes.
    /// Never create or upgrade a use lock while attempting exclusive admission.
    pub fn index_use_exclusive_existing(&self, identity: &WorkspaceIdentity) -> Result<UseGuard> {
        identity.verify()?;
        self.reject_root_overlap(identity)?;
        for path in [
            &self.cache,
            &self.cache.join("indexes"),
            &self.index_dir(identity),
        ] {
            private_dir(path)?;
        }
        UseGuard::acquire_existing(&self.index_use_lock(identity), true, true)
    }
    /// Admit a daemon-local writer without electing among processes. The shared
    /// use lock stays held for the writer's lifetime; exclusive GC cannot unlink
    /// an index while the writer uses it.
    pub fn writer(&self, identity: Arc<WorkspaceIdentity>) -> Result<WriterGuard> {
        let use_guard = self.index_use_existing(&identity)?;
        WriterGuard::new(self, identity, use_guard, false)
    }
    /// Activation retains the existing exclusive use lock through publication.
    pub fn writer_under_exclusive(
        &self,
        identity: Arc<WorkspaceIdentity>,
        use_guard: UseGuard,
    ) -> Result<WriterGuard> {
        WriterGuard::new(self, identity, use_guard, true)
    }
    pub fn validate_external(
        &self,
        identity: &WorkspaceIdentity,
        destinations: &[PathBuf],
    ) -> Result<()> {
        let protected = [
            identity.root.clone(),
            resolve_existing_ancestor(&self.cache)?,
            resolve_existing_ancestor(&self.data)?,
        ];
        let resolved: Vec<PathBuf> = destinations
            .iter()
            .map(|p| resolve_existing_ancestor(p))
            .collect::<Result<_>>()?;
        for target in &resolved {
            ensure!(
                !protected.iter().any(|p| overlaps(target, p)),
                "external destination overlaps checkout or topology: {}",
                target.display()
            );
            for parent in target.ancestors() {
                if parent.join(".git").symlink_metadata().is_ok() {
                    bail!(
                        "external destination inside Git checkout: {}",
                        target.display()
                    );
                }
            }
        }
        for (i, a) in resolved.iter().enumerate() {
            ensure!(
                !resolved[i + 1..].iter().any(|b| overlaps(a, b)),
                "external destinations overlap"
            );
        }
        Ok(())
    }
}
fn overlaps(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}
fn resolve_existing_ancestor(path: &Path) -> Result<PathBuf> {
    ensure!(path.is_absolute(), "external path must be absolute");
    let mut rest = vec![];
    let mut p = path;
    while fs::symlink_metadata(p).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
        rest.push(
            p.file_name()
                .context("invalid external path")?
                .to_os_string(),
        );
        p = p.parent().context("invalid external path")?;
    }
    let mut out = fs::canonicalize(p)?;
    for c in rest.iter().rev() {
        match Path::new(c).components().next() {
            Some(Component::ParentDir) => {
                out.pop();
            }
            Some(Component::CurDir) => {}
            _ => out.push(c),
        }
    }
    Ok(out)
}

#[derive(Debug)]
pub struct WorkspaceIdentity {
    pub root: PathBuf,
    pub root_key: String,
    pub record_id: String,
    pub device: u64,
    pub inode: u64,
    git_dir: Option<PathBuf>,
    marker: Option<Uuid>,
    root_handle: File,
}
impl WorkspaceIdentity {
    pub fn discover(explicit: Option<&Path>, cwd: &Path) -> Result<Self> {
        Self::discover_with_marker_hook(explicit, cwd, |_| Ok(()))
    }
    /// Fixture hook to inject a failure immediately before marker descriptor fsync.
    pub fn discover_with_marker_sync_hook(
        explicit: Option<&Path>,
        cwd: &Path,
        before_sync: impl FnOnce() -> Result<()>,
    ) -> Result<Self> {
        let mut before_sync = Some(before_sync);
        Self::discover_with_marker_hook(explicit, cwd, |stage| {
            if stage == MarkerStage::MarkerSync {
                before_sync.take().context("marker sync hook reused")?()
            } else {
                Ok(())
            }
        })
    }
    /// Fixture-only interleaving and durability hook; ordinary discovery supplies no barrier.
    pub fn discover_with_marker_hook(
        explicit: Option<&Path>,
        cwd: &Path,
        mut hook: impl FnMut(MarkerStage) -> Result<()>,
    ) -> Result<Self> {
        Self::discover_unattached(explicit, cwd)?.attach_marker_with_hook(&mut hook)
    }
    /// Inspect identity without creating the Git marker, for external destination preflight.
    pub fn discover_unattached(explicit: Option<&Path>, cwd: &Path) -> Result<Self> {
        let selected = if let Some(p) = explicit {
            p.to_owned()
        } else {
            let cwd = fs::canonicalize(cwd)?;
            let mut found = None;
            for p in cwd.ancestors() {
                match fs::symlink_metadata(p.join(".git")) {
                    Ok(_) => {
                        found = Some(p.to_owned());
                        break;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e.into()),
                }
            }
            found.unwrap_or(cwd)
        };
        ensure!(
            !metadata(&selected)?.file_type().is_symlink(),
            "root_changed: final root symlink"
        );
        let root = fs::canonicalize(selected)?;
        ensure!(
            root.is_absolute() && root.to_str().is_some() && metadata(&root)?.is_dir(),
            "invalid workspace root"
        );
        if explicit.is_none() {
            ensure!(
                root.parent().is_some() && Some(root.as_path()) != dirs_home().as_deref(),
                "implicit home or filesystem root refused"
            );
        }
        let root_handle = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(&root)?;
        let m = root_handle.metadata()?;
        let spelling = root.to_str().context("non-UTF8 workspace")?;
        let spelling = if spelling == "/" {
            spelling
        } else {
            spelling.trim_end_matches('/')
        };
        let root_key = hex::encode(Sha256::digest(spelling.as_bytes()));
        let git_dir = match fs::symlink_metadata(root.join(".git")) {
            Ok(m) if m.is_dir() && !m.file_type().is_symlink() => Some(root.join(".git")),
            Ok(m) if m.is_file() && !m.file_type().is_symlink() => {
                Some(parse_git_pointer(&root.join(".git"))?)
            }
            Ok(_) => bail!("unsafe .git entry"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        let record_id = format!("path-{root_key}");
        Ok(Self {
            root,
            root_key,
            record_id,
            device: m.dev(),
            inode: m.ino(),
            git_dir,
            marker: None,
            root_handle,
        })
    }
    pub fn attach_marker(self) -> Result<Self> {
        self.attach_marker_with_hook(&mut |_| Ok(()))
    }
    /// Status observes an existing Git workspace identity without creating or
    /// fsyncing the marker. A missing marker means no published workspace.
    pub fn attach_existing_marker_readonly(mut self) -> Result<Self> {
        if let Some(git) = &self.git_dir {
            check_marker_git_dir(git)?;
            let path = git.join("trellis/workspace-id");
            let marker = read_marker_readonly(&path).map_err(|error| {
                if error
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound)
                {
                    anyhow::anyhow!("index_not_ready: no published workspace identity")
                } else {
                    error
                }
            })?;
            self.record_id = marker.to_string();
            self.marker = Some(marker);
        }
        self.verify_readonly()?;
        Ok(self)
    }
    fn attach_marker_with_hook(
        mut self,
        hook: &mut impl FnMut(MarkerStage) -> Result<()>,
    ) -> Result<Self> {
        let current = metadata(&self.root).context("root_changed")?;
        let captured = self.root_handle.metadata()?;
        ensure!(
            current.is_dir()
                && !current.file_type().is_symlink()
                && (current.dev(), current.ino()) == (self.device, self.inode)
                && (captured.dev(), captured.ino()) == (self.device, self.inode),
            "root_changed"
        );
        if let Some(git) = &self.git_dir {
            ensure!(
                resolve_git_dir(&self.root)?.as_deref() == Some(git),
                "workspace_id_changed"
            );
            let marker = marker_at(git, hook)?;
            self.record_id = marker.to_string();
            self.marker = Some(marker);
        }
        self.verify()?;
        Ok(self)
    }
    /// Only a proven pathname loss authorizes old-root queue failure. A changed
    /// workspace marker or an unreadable pathname is not proof of replacement.
    pub(crate) fn root_path_replaced(&self) -> Result<bool> {
        let held = self.root_handle.metadata()?;
        ensure!(
            (held.dev(), held.ino()) == (self.device, self.inode),
            "root_changed: captured handle identity changed"
        );
        self.root_path_replaced_from(fs::symlink_metadata(&self.root))
    }
    fn root_path_replaced_from(&self, named: std::io::Result<fs::Metadata>) -> Result<bool> {
        match named {
            Ok(m) => Ok(!m.is_dir()
                || m.file_type().is_symlink()
                || (m.dev(), m.ino()) != (self.device, self.inode)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(true),
            Err(error) => Err(error.into()),
        }
    }
    pub fn verify(&self) -> Result<()> {
        self.verify_with_marker(false)
    }
    /// Recheck the same open root and marker without discovering or creating a
    /// different identity when another owner repaired a pending derived index.
    pub(crate) fn verified_clone(&self) -> Result<Self> {
        self.verify()?;
        Ok(Self {
            root: self.root.clone(),
            root_key: self.root_key.clone(),
            record_id: self.record_id.clone(),
            device: self.device,
            inode: self.inode,
            git_dir: self.git_dir.clone(),
            marker: self.marker,
            root_handle: self.root_handle.try_clone()?,
        })
    }

    #[cfg(feature = "test-support")]
    pub fn verified_clone_for_tests(&self) -> Result<Self> {
        self.verified_clone()
    }
    pub fn verify_readonly(&self) -> Result<()> {
        self.verify_with_marker(true)
    }
    fn verify_with_marker(&self, readonly: bool) -> Result<()> {
        let m = fs::symlink_metadata(&self.root).context("root_changed")?;
        let handle = self.root_handle.metadata()?;
        ensure!(
            m.is_dir()
                && !m.file_type().is_symlink()
                && (m.dev(), m.ino()) == (self.device, self.inode)
                && (handle.dev(), handle.ino()) == (self.device, self.inode),
            "root_changed"
        );
        if let Some(git) = &self.git_dir {
            ensure!(
                resolve_git_dir(&self.root)?.as_deref() == Some(git),
                "workspace_id_changed"
            );
            let marker = if readonly {
                read_marker_readonly(&git.join("trellis/workspace-id"))?
            } else {
                read_marker(&git.join("trellis/workspace-id"))?
            };
            ensure!(Some(marker) == self.marker, "workspace_id_changed");
        }
        Ok(())
    }
    /// Resolve the common Git directory without creating any managed storage.
    /// Both the held root and its pathname must still designate this checkout.
    pub fn git_common_dir(&self) -> Result<PathBuf> {
        self.git_common_dir_by(None)
    }
    /// The lookup waits at most its own bound, and never past `by` (#131):
    /// a caller's deadline caps the wait, and reaching either is `unavailable`.
    pub fn git_common_dir_by(&self, by: Option<std::time::Instant>) -> Result<PathBuf> {
        if let Some(git) = crate::testing::fixture_git() {
            return self.git_common_dir_with_executable_by(&git, by);
        }
        match self.read_git_common_dir_by(by, std::time::Instant::now)? {
            Some(path) => Ok(path),
            None => self.git_common_dir_with_executable_by(Path::new("git"), by),
        }
    }
    /// [`Self::read_git_common_dir`] between two checks of the root. An answer that comes only after
    /// `by`, on the clock `now`, is `unavailable`, as from Git.
    fn read_git_common_dir_by(
        &self,
        by: Option<std::time::Instant>,
        now: impl Fn() -> std::time::Instant,
    ) -> Result<Option<PathBuf>> {
        self.verify_readonly()?;
        let in_time = || by.is_none_or(|by| now() < by);
        if !in_time() {
            return Ok(None);
        }
        let Some(path) = self.read_git_common_dir() else {
            return Ok(None);
        };
        self.verify_readonly()?;
        ensure!(
            in_time(),
            "unavailable: Git common-directory lookup timed out"
        );
        Ok(Some(path))
    }
    /// The common Git directory of an ordinary checkout, read without starting Git (#2082);
    /// `None` leaves the answer to Git, as for a root that was no checkout when it was discovered.
    pub(crate) fn read_git_common_dir(&self) -> Option<PathBuf> {
        self.git_dir.as_ref()?;
        common_dir::read(&self.root, owner(), |name| std::env::var_os(name).is_some())
    }
    /// Alternate executable permits a deterministic stalled-child fixture.
    #[doc(hidden)]
    pub fn git_common_dir_with_executable(&self, executable: &Path) -> Result<PathBuf> {
        self.git_common_dir_with_executable_by(executable, None)
    }
    fn git_common_dir_with_executable_by(
        &self,
        executable: &Path,
        by: Option<std::time::Instant>,
    ) -> Result<PathBuf> {
        self.verify_readonly()?;
        ensure!(
            self.git_dir.is_some(),
            "not_checkout: missing Git directory"
        );
        let bound = std::time::Instant::now() + Duration::from_millis(750);
        let deadline = by.map_or(bound, |by| by.min(bound));
        ensure!(
            std::time::Instant::now() < deadline,
            "unavailable: Git common-directory lookup timed out"
        );
        let mut child = std::process::Command::new(executable)
            .arg("-C")
            .arg(&self.root)
            .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_COMMON_DIR")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .context("unavailable: start Git common-directory lookup")?;
        let stdout = child.stdout.take().context("missing Git output")?;
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        let reader = std::thread::spawn(move || {
            let mut output = Vec::new();
            let result = stdout.take(4097).read_to_end(&mut output);
            let _ = sender.send(result.map(|_| output));
        });
        let output = match receiver
            .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
        {
            Ok(result) => result,
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                // A shell wrapper's descendant can still hold the inherited pipe.
                // Drop the join handle: its bounded reader exits when that pipe closes.
                drop(reader);
                bail!("unavailable: Git common-directory lookup timed out");
            }
        };
        if output.as_ref().is_ok_and(|bytes| bytes.len() > 4096) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = reader.join();
            bail!("unavailable: Git common directory exceeds path limit");
        }
        reader
            .join()
            .map_err(|_| anyhow::anyhow!("unavailable: Git output reader failed"))?;
        let output = output.context("unavailable: read Git common directory")?;
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if std::time::Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                bail!("unavailable: Git common-directory lookup timed out");
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        ensure!(
            status.success(),
            "not_checkout: Git common directory unavailable"
        );
        let text = std::str::from_utf8(&output)?.trim_end_matches('\n');
        ensure!(
            !text.contains(['\r', '\n', '\0']),
            "invalid Git common directory"
        );
        let path = PathBuf::from(text);
        ensure!(path.is_absolute(), "invalid Git common directory");
        let path = fs::canonicalize(path)?;
        ensure!(metadata(&path)?.is_dir(), "invalid Git common directory");
        self.verify_readonly()?;
        Ok(path)
    }
    pub fn git_dir(&self) -> Option<&Path> {
        self.git_dir.as_deref()
    }
}
fn dirs_home() -> Option<PathBuf> {
    directories::BaseDirs::new().map(|d| d.home_dir().to_owned())
}
fn resolve_git_dir(root: &Path) -> Result<Option<PathBuf>> {
    let p = root.join(".git");
    match metadata(&p) {
        Ok(m) if m.is_dir() && !m.file_type().is_symlink() => Ok(Some(p)),
        Ok(m) if m.is_file() && !m.file_type().is_symlink() => Ok(Some(parse_git_pointer(&p)?)),
        Ok(_) => bail!("unsafe .git entry"),
        Err(e)
            if e.downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
        {
            Ok(None)
        }
        Err(e) => Err(e),
    }
}
fn parse_git_pointer(path: &Path) -> Result<PathBuf> {
    let m = metadata(path)?;
    ensure!(
        m.uid() == owner() && m.nlink() == 1 && m.len() <= 4096,
        "unsafe .git pointer"
    );
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    let opened = file.metadata()?;
    ensure!(
        opened.is_file()
            && opened.uid() == owner()
            && opened.nlink() == 1
            && (opened.dev(), opened.ino()) == (m.dev(), m.ino()),
        "unsafe .git pointer"
    );
    let mut bytes = Vec::new();
    file.take(4097).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= 4096 && !bytes.contains(&0),
        "invalid .git pointer"
    );
    let text = std::str::from_utf8(&bytes)?;
    let value = text
        .strip_prefix("gitdir: ")
        .context("invalid .git pointer")?;
    let value = value
        .strip_suffix("\r\n")
        .or_else(|| value.strip_suffix('\n'))
        .unwrap_or(value);
    ensure!(
        !value.is_empty() && value.trim() == value && !value.contains(['\r', '\n']),
        "invalid .git pointer"
    );
    let target = path.parent().unwrap().join(value);
    let mut normalized = PathBuf::new();
    for component in target.components() {
        match component {
            Component::Prefix(_) | Component::RootDir | Component::Normal(_) => {
                normalized.push(component)
            }
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
        }
    }
    ensure!(normalized.is_absolute(), "invalid .git pointer target");
    for p in normalized.ancestors().collect::<Vec<_>>().iter().rev() {
        let m = metadata(p)?;
        ensure!(
            !m.file_type().is_symlink(),
            "symlink Git directory traversal"
        );
    }
    let m = metadata(&normalized)?;
    check_git_dir_type(&normalized, &m)?;
    check_git_dir_owner(&normalized, m.uid(), owner())?;
    Ok(normalized)
}

fn check_marker_git_dir(path: &Path) -> Result<()> {
    check_git_dir_owner(path, metadata(path)?.uid(), owner())?;
    check_git_dir_type(path, &metadata(path)?)
}

fn check_git_dir_type(path: &Path, metadata: &fs::Metadata) -> Result<()> {
    ensure!(
        metadata.is_dir(),
        "unsafe Git directory: {} is not a directory",
        path.display()
    );
    Ok(())
}

fn check_git_dir_owner(path: &Path, owner_uid: u32, current_uid: u32) -> Result<()> {
    ensure!(
        owner_uid == current_uid,
        "unsafe Git directory: {} is owned by UID {owner_uid}, but Trellis's effective UID is \
         {current_uid}; run Trellis as the directory owner or correct the directory's ownership \
         if appropriate",
        path.display()
    );
    Ok(())
}

/// Stages exposed only to integration fixtures; no production behavior depends on a hook.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkerStage {
    CreatedBeforeWrite,
    ShortRead,
    ShortRechecked,
    MarkerSync,
    PrivateDirSync,
    GitDirSync,
}

enum MarkerRead {
    Valid(Uuid, File),
    Short(File),
}
fn read_marker_file(path: &Path) -> Result<MarkerRead> {
    classify_marker_file(path, open_file(path, false)?)
}
fn classify_marker_file(path: &Path, f: File) -> Result<MarkerRead> {
    let mut data = Vec::new();
    (&f).take(37).read_to_end(&mut data)?;
    private_file(path, &f)?;
    if data.len() < 36 {
        return Ok(MarkerRead::Short(f));
    }
    ensure!(data.len() == 36, "invalid workspace-id marker");
    let text = std::str::from_utf8(&data)?;
    let id = Uuid::parse_str(text)?;
    ensure!(
        !id.is_nil() && id.get_version_num() == 4 && id.to_string() == text,
        "invalid workspace-id marker"
    );
    Ok(MarkerRead::Valid(id, f))
}
fn read_marker_readonly(path: &Path) -> Result<Uuid> {
    match classify_marker_file(path, open_file_readonly(path)?)? {
        MarkerRead::Valid(id, _) => Ok(id),
        MarkerRead::Short(_) => bail!("invalid workspace-id marker"),
    }
}
fn read_marker(path: &Path) -> Result<Uuid> {
    match read_marker_file(path)? {
        MarkerRead::Valid(id, _) => Ok(id),
        MarkerRead::Short(_) => bail!("invalid workspace-id marker"),
    }
}
fn read_marker_during_creation(
    path: &Path,
    first: MarkerRead,
    hook: &mut impl FnMut(MarkerStage) -> Result<()>,
) -> Result<(Uuid, File)> {
    let mut current = first;
    let mut original_short: Option<File> = None;
    for attempt in 0..20 {
        match current {
            MarkerRead::Valid(id, file) => return Ok((id, file)),
            MarkerRead::Short(file) => {
                hook(MarkerStage::ShortRead)?;
                private_file(path, &file)?;
                if attempt == 19 {
                    bail!("invalid workspace-id marker: persistently short");
                }
                if original_short.is_none() {
                    original_short = Some(file);
                }
                hook(MarkerStage::ShortRechecked)?;
                std::thread::sleep(Duration::from_millis(5));
                let reopened = read_marker_file(path)?;
                let reopened_file = match &reopened {
                    MarkerRead::Valid(_, file) | MarkerRead::Short(file) => file,
                };
                let original = original_short.as_ref().expect("short marker was observed");
                let before = original.metadata()?;
                let after = reopened_file.metadata()?;
                ensure!(
                    (before.dev(), before.ino()) == (after.dev(), after.ino()),
                    "workspace-id marker changed during retry"
                );
                current = reopened;
            }
        }
    }
    unreachable!()
}
fn durable_marker(
    path: &Path,
    trellis: &Path,
    git: &Path,
    file: &File,
    hook: &mut impl FnMut(MarkerStage) -> Result<()>,
) -> Result<()> {
    private_file(path, file).context("workspace_id_not_durable")?;
    hook(MarkerStage::MarkerSync).context("workspace_id_not_durable")?;
    file.sync_all().context("workspace_id_not_durable")?;
    private_file(path, file).context("workspace_id_not_durable")?;
    hook(MarkerStage::PrivateDirSync).context("workspace_id_not_durable")?;
    sync_directory(trellis).context("workspace_id_not_durable")?;
    private_file(path, file).context("workspace_id_not_durable")?;
    hook(MarkerStage::GitDirSync).context("workspace_id_not_durable")?;
    sync_directory(git).context("workspace_id_not_durable")?;
    private_file(path, file).context("workspace_id_not_durable")
}
fn marker_at(git: &Path, hook: &mut impl FnMut(MarkerStage) -> Result<()>) -> Result<Uuid> {
    check_marker_git_dir(git)?;
    let trellis = git.join("trellis");
    make_private(&trellis)?;
    let path = trellis.join("workspace-id");
    // Only an absent initial pathname may start a new UUID. Once opened,
    // descriptor/path failures (including NotFound) must not regenerate it.
    let initial = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&path);
    match initial {
        Ok(file) => {
            let first = classify_marker_file(&path, file)?;
            let (id, file) = read_marker_during_creation(&path, first, hook)?;
            durable_marker(&path, &trellis, git, &file, hook)?;
            Ok(id)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let id = Uuid::new_v4();
            let created = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&path);
            match created {
                Ok(mut f) => {
                    private_file(&path, &f)?;
                    hook(MarkerStage::CreatedBeforeWrite)?;
                    f.write_all(id.to_string().as_bytes())?;
                    durable_marker(&path, &trellis, git, &f, hook)?;
                    Ok(id)
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    let first = read_marker_file(&path)?;
                    let (id, file) = read_marker_during_creation(&path, first, hook)?;
                    durable_marker(&path, &trellis, git, &file, hook)?;
                    Ok(id)
                }
                Err(e) => Err(e.into()),
            }
        }
        Err(e) => Err(e.into()),
    }
}
#[derive(Debug)]
pub(crate) struct StorageBusy;
impl std::fmt::Display for StorageBusy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("storage_busy")
    }
}
impl std::error::Error for StorageBusy {}

#[derive(Debug)]
pub struct UseGuard {
    file: File,
    path: PathBuf,
    exclusive: bool,
}
impl UseGuard {
    pub fn acquire(path: &Path, exclusive: bool, nonblocking: bool) -> Result<Self> {
        Self::acquire_with_hook(path, exclusive, nonblocking, || Ok(()))
    }
    /// Fixture barrier after the first inode is opened, before flock.
    pub fn acquire_with_hook(
        path: &Path,
        exclusive: bool,
        nonblocking: bool,
        after_open: impl FnOnce() -> Result<()>,
    ) -> Result<Self> {
        Self::acquire_mode(path, exclusive, nonblocking, true, false, after_open)
    }
    pub fn acquire_existing_with_hook(
        path: &Path,
        exclusive: bool,
        nonblocking: bool,
        after_open: impl FnOnce() -> Result<()>,
    ) -> Result<Self> {
        Self::acquire_mode(path, exclusive, nonblocking, false, false, after_open)
    }
    pub fn acquire_existing(path: &Path, exclusive: bool, nonblocking: bool) -> Result<Self> {
        Self::acquire_existing_with_hook(path, exclusive, nonblocking, || Ok(()))
    }
    pub fn acquire_existing_readonly(path: &Path) -> Result<Self> {
        Self::acquire_mode(path, false, true, false, true, || Ok(()))
    }
    pub fn acquire_existing_readonly_exclusive(path: &Path) -> Result<Self> {
        Self::acquire_mode(path, true, true, false, true, || Ok(()))
    }
    fn acquire_mode(
        path: &Path,
        exclusive: bool,
        nonblocking: bool,
        create: bool,
        readonly: bool,
        after_open: impl FnOnce() -> Result<()>,
    ) -> Result<Self> {
        let flags = (if exclusive {
            libc::LOCK_EX
        } else {
            libc::LOCK_SH
        }) | (if nonblocking { libc::LOCK_NB } else { 0 });
        let mut hook = Some(after_open);
        ensure!(
            !readonly || !create,
            "read-only use lock cannot create a pathname"
        );
        for _ in 0..20 {
            let file = if readonly {
                open_file_readonly(path)?
            } else {
                open_file(path, create)?
            };
            if let Some(after_open) = hook.take() {
                after_open()?;
            }
            let status = unsafe { libc::flock(file.as_raw_fd(), flags) };
            if status != 0 {
                let e = std::io::Error::last_os_error();
                if e.kind() == std::io::ErrorKind::WouldBlock {
                    return Err(StorageBusy.into());
                }
                return Err(e.into());
            }
            let named = fs::symlink_metadata(path);
            if let Ok(m) = &named {
                let fd = file.metadata()?;
                if (m.dev(), m.ino()) == (fd.dev(), fd.ino()) {
                    private_file(path, &file)?;
                    return Ok(Self {
                        file,
                        path: path.to_owned(),
                        exclusive,
                    });
                }
            } else if !named
                .as_ref()
                .err()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            {
                named?;
            }
        }
        bail!("lock pathname changed repeatedly: {}", path.display())
    }
    pub fn verify(&self) -> Result<()> {
        private_file(&self.path, &self.file)
    }
    fn belongs_to(&self, path: &Path, exclusive: bool) -> Result<()> {
        ensure!(
            self.path == path && self.exclusive == exclusive,
            "unsafe_index: wrong index use lock path or mode"
        );
        self.verify()
    }
    pub(crate) fn verify_exclusive_path(&self, path: &Path) -> Result<()> {
        self.belongs_to(path, true)
    }
    fn downgrade_to_shared(&mut self) -> Result<()> {
        ensure!(
            self.exclusive,
            "unsafe_index: exclusive use lock required for downgrade"
        );
        self.verify()?;
        let status = unsafe { libc::flock(self.file.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) };
        if status != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        self.exclusive = false;
        self.verify()
    }
    pub fn remove_last(self) -> Result<()> {
        ensure!(self.exclusive, "exclusive use lock required for removal");
        self.verify()?;
        fs::remove_file(&self.path)?;
        sync_directory(self.path.parent().context("lock parent missing")?)
    }
}
impl Drop for UseGuard {
    fn drop(&mut self) {
        unsafe { libc::flock(self.file.as_raw_fd(), libc::LOCK_UN) };
    }
}

/// A daemon-local writer admission. This is not a cross-process election:
/// concurrent daemons coordinate mutations through SQLite and retained use locks.
#[derive(Debug)]
pub struct WriterGuard {
    identity: Arc<WorkspaceIdentity>,
    use_guard: UseGuard,
    /// An ephemeral request-claim token, never persisted in an election file.
    pub incarnation: Uuid,
}
impl WriterGuard {
    fn new(
        roots: &TopologyRoots,
        identity: Arc<WorkspaceIdentity>,
        use_guard: UseGuard,
        exclusive: bool,
    ) -> Result<Self> {
        identity.verify()?;
        use_guard.belongs_to(&roots.index_use_lock(&identity), exclusive)?;
        Ok(Self {
            identity,
            use_guard,
            incarnation: Uuid::new_v4(),
        })
    }
    pub fn verify(&self) -> Result<()> {
        self.identity.verify()?;
        self.use_guard.verify()
    }
    pub fn belongs_to(&self, identity: &WorkspaceIdentity) -> Result<()> {
        identity.verify()?;
        self.verify()?;
        ensure!(
            self.identity.root == identity.root
                && self.identity.root_key == identity.root_key
                && self.identity.record_id == identity.record_id
                && self.identity.device == identity.device
                && self.identity.inode == identity.inode,
            "storage_busy: writer belongs to another workspace"
        );
        self.use_guard.verify()
    }
    pub fn verify_exclusive_use(&self, use_path: &Path) -> Result<()> {
        self.verify()?;
        self.use_guard.belongs_to(use_path, true)
    }
    pub(crate) fn exclusive_use_guard(&self, use_path: &Path) -> Result<&UseGuard> {
        self.verify_exclusive_use(use_path)?;
        Ok(&self.use_guard)
    }
    pub fn downgrade_use_to_shared(&mut self) -> Result<()> {
        self.verify()?;
        self.use_guard.downgrade_to_shared()?;
        self.verify()
    }
}

#[derive(Debug)]
pub struct WriterSession {
    guard: WriterGuard,
}
impl WriterSession {
    pub fn writer(guard: WriterGuard) -> Self {
        Self { guard }
    }
    pub fn writer_guard(&self) -> Result<&WriterGuard> {
        self.verify()?;
        Ok(&self.guard)
    }
    pub fn incarnation(&self) -> Uuid {
        self.guard.incarnation
    }
    pub fn verify(&self) -> Result<()> {
        self.guard.verify()
    }
    pub fn belongs_to(&self, identity: &WorkspaceIdentity) -> Result<()> {
        self.guard.belongs_to(identity)
    }
}

/// The report is a read-only snapshot of derived indexes; it never creates a
/// use lock or a database. `eligible` is not a deletion permit.
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GcReport {
    pub derived: Vec<DerivedReport>,
    pub vectors: crate::search_vectors::VectorCacheReport,
}
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DerivedReport {
    pub root_key: String,
    pub status: &'static str,
    pub reason: &'static str,
}

/// What one GC pass collected and what it skipped, with why (`trellis gc --run`).
#[derive(Debug, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GcRunReport {
    pub collected: Vec<DerivedReport>,
    pub skipped: Vec<DerivedReport>,
}
impl GcRunReport {
    fn skip(&mut self, root_key: String, reason: &'static str) {
        self.skipped.push(DerivedReport {
            root_key,
            status: "skipped",
            reason,
        });
    }
}

const GC_AGE_SECONDS: i64 = 30 * 24 * 60 * 60;
/// The automatic pass runs at most hourly after a completed scan (owner, 2026-11-25).
const GC_INTERVAL_SECONDS: i64 = 60 * 60;
/// A started pass fences the next attempt for this long, so a pass that crashes
/// the daemon cannot run again at every restart.
const GC_ATTEMPT_FENCE_SECONDS: i64 = 60 * 60;
/// Written only after a completed scan.
const GC_COMPLETED_STAMP: &str = "gc-last-run";
/// Written before a scan starts.
const GC_ATTEMPT_STAMP: &str = "gc-last-attempt";
const MAX_TRUSTED_SECONDS: i64 = 9_007_199_254_740_991;

/// A persisted open age is trusted only when positive and no later than this report's clock.
pub fn classify_index_age(now_secs: i64, opened_secs: Option<i64>) -> (&'static str, &'static str) {
    match opened_secs {
        Some(opened) if opened > 0 && opened <= MAX_TRUSTED_SECONDS && opened <= now_secs => {
            if now_secs - opened >= GC_AGE_SECONDS {
                ("eligible", "age_30_days")
            } else {
                ("unknown", "recent_open")
            }
        }
        _ => ("unknown", "age_unknown"),
    }
}

fn managed_existing(base: &Path, child: &str) -> Result<Option<PathBuf>> {
    for path in [base.to_owned(), base.join(child)] {
        match fs::symlink_metadata(&path) {
            Ok(_) => private_dir(&path)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(Some(base.join(child)))
}
/// Remove one checkout's producer state. Absent is fine. The caller holds the
/// key's exclusive use lock, so no activation can recreate it meanwhile.
fn remove_producer_state(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(_) => fs::remove_dir_all(path)
            .with_context(|| format!("remove producer state {}", path.display()))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    }
    sync_directory(path.parent().context("producer state parent missing")?)
}
fn lower_hex(text: &str, length: usize) -> bool {
    text.len() == length
        && text
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

// Retire inspection witnesses before releasing the verified use lock. The
// retirement itself serializes with SQLite open/close and defers borrowed or
// live witnesses; if the lock identity was lost, conservatively retain them.
struct GcInspectionWitnesses<'a> {
    guard: &'a UseGuard,
    paths: Vec<PathBuf>,
    suspended: Vec<PathBuf>,
}
impl Drop for GcInspectionWitnesses<'_> {
    fn drop(&mut self) {
        if self
            .paths
            .first()
            .and_then(|path| path.parent())
            .is_some_and(|dir| {
                self.guard
                    .verify_exclusive_path(&dir.with_extension("lock"))
                    .is_ok()
            })
        {
            drop(super::SqliteWitnessRetirement(std::mem::take(
                &mut self.paths,
            )));
        } else if !self.suspended.is_empty() {
            // No verified use guard: restore prior requests without closing
            // descriptors or disturbing requests inserted during inspection.
            let mut registry = super::sqlite_witnesses()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            registry.retired.extend(self.suspended.drain(..));
        }
    }
}

fn readonly_index_db(path: &Path) -> Result<super::ProtectedSqliteConnection> {
    use rusqlite::OpenFlags;
    let file = super::retained_sqlite_file(path, false, false, false)?;
    private_file(path, &file)?;
    for suffix in ["-wal", "-shm", "-journal"] {
        let sidecar = path.with_file_name(format!(
            "{}{}",
            path.file_name().unwrap().to_string_lossy(),
            suffix
        ));
        match fs::symlink_metadata(&sidecar) {
            Ok(_) => bail!("recovery sidecar present"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    let db = super::protected_sqlite_open(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    private_file(path, &file)?;
    db.busy_timeout(Duration::ZERO)?;
    db.pragma_update(None, "query_only", "ON")?;
    let journal: String = db.pragma_query_value(None, "journal_mode", |r| r.get(0))?;
    ensure!(journal == "delete", "incompatible database journal mode");
    Ok(db)
}
fn inspect_index(dir: &Path, key: &str, now_secs: i64) -> Result<(&'static str, &'static str)> {
    inspect_index_with_open_hook(dir, key, now_secs, |_| Ok(()))
}
fn inspect_index_with_open_hook(
    dir: &Path,
    key: &str,
    now_secs: i64,
    before_snapshot: impl FnOnce(&rusqlite::Connection) -> Result<()>,
) -> Result<(&'static str, &'static str)> {
    private_dir(dir)?;
    let mut connection = readonly_index_db(&dir.join("index.db"))?;
    before_snapshot(&connection)?;
    let tx = connection.transaction()?;
    let db = &tx;
    let version: i64 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
    // Any earlier schema is disposable and never readable by this binary
    // (#253): collect it without inspecting its layout, root or age.
    if old_index_schema(version) {
        return Ok(("eligible", "old_schema"));
    }
    if version != i64::from(super::DATABASE_SCHEMA_VERSION) {
        return Ok(("unknown", "unknown_index_schema"));
    }
    // The cheap root and age test runs first (#1316): an entry it keeps needs no
    // shape, supersession or integrity proof. Only an eligible verdict, or one the
    // metadata cannot give, goes on to every validation below.
    if let Ok(verdict) = root_age_verdict(db, key, now_secs)
        && verdict.0 != "eligible"
    {
        return Ok(verdict);
    }
    if super::validate_cache_shape(db).is_err() {
        return Ok(("unknown", "unknown_index_shape"));
    }
    if super::validate_supersessions(db).is_err() {
        return Ok(("unknown", "invalid_supersession_inventory"));
    }
    let verdict = root_age_verdict(db, key, now_secs)?;
    let integrity: String = db.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
    ensure!(integrity == "ok", "incompatible index integrity");
    Ok(verdict)
}

/// The recorded root identity and open age of a current-schema index, read from
/// its metadata row alone. It proves nothing about the rest of the file.
fn root_age_verdict(
    db: &rusqlite::Connection,
    key: &str,
    now_secs: i64,
) -> Result<(&'static str, &'static str)> {
    let version: i64 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
    let count: i64 = db.query_row("SELECT count(*) FROM index_metadata", [], |r| r.get(0))?;
    ensure!(count == 1, "incompatible index metadata cardinality");
    let (schema, extractor, spelling, dev, ino, age): (i64, String, String, String, String, rusqlite::types::Value) = db.query_row(
        "SELECT schema_version,extractor_version,root_spelling,root_device,root_inode,last_opened_at FROM index_metadata WHERE singleton=1", [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))?;
    ensure!(
        schema == version
            && extractor == super::EXTRACTOR_VERSION
            && Path::new(&spelling).is_absolute()
            && hex::encode(Sha256::digest(spelling.as_bytes())) == key,
        "incompatible index identity"
    );
    let device: u64 = dev.parse()?;
    let inode: u64 = ino.parse()?;
    ensure!(device > 0 && inode > 0, "invalid root identity");
    let age = match age {
        rusqlite::types::Value::Integer(n) => Some(n),
        _ => None,
    };
    for ancestor in Path::new(&spelling)
        .ancestors()
        .collect::<Vec<_>>()
        .iter()
        .rev()
    {
        match fs::symlink_metadata(ancestor) {
            Ok(m) if m.is_dir() && !m.file_type().is_symlink() => {}
            Ok(m) if m.file_type().is_symlink() => return Ok(("unknown", "root_identity_unknown")),
            Ok(_) if *ancestor == Path::new(&spelling) => break,
            Ok(_) => return Ok(("unknown", "root_identity_unknown")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(("eligible", "root_missing"));
            }
            Err(_) => return Ok(("unknown", "root_identity_unknown")),
        }
    }
    match fs::symlink_metadata(&spelling) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(("eligible", "root_missing")),
        // The spelling is proven by the key; the inode completes the root identity. `st_dev`
        // is not compared: APFS renumbers it across reboots, so a device-only difference is
        // the same root, never `root_replaced` (#813).
        Ok(m) if m.is_dir() && !m.file_type().is_symlink() && m.ino() == inode => {
            Ok(classify_index_age(now_secs, age))
        }
        Ok(m) if !m.file_type().is_symlink() => Ok(("eligible", "root_replaced")),
        _ => Ok(("unknown", "root_identity_unknown")),
    }
}

/// Fault stages are exposed only to deterministic storage integration fixtures.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GcStage {
    BeforeStampRename,
    BeforeCandidate,
    BeforeCandidateUnlink,
    AfterFirstDbUnlink,
    AfterParentSync,
}

/// Schemas before the current schema are disposable: no released binary that wrote
/// one can be served by this one, so GC needs no layout, root or age proof.
fn old_index_schema(version: i64) -> bool {
    (1..i64::from(super::DATABASE_SCHEMA_VERSION)).contains(&version)
}

/// A recreation's private stage, `index.db.tmp-<uuid>`, or one of that stage's own
/// SQLite sidecars. Returns the stage database's name. Only the checkout's writer
/// creates one, and it is never published under that name (#1316).
pub(crate) fn index_stage_name(name: &str) -> Option<&str> {
    const PREFIX: &str = "index.db.tmp-";
    let rest = name.strip_prefix(PREFIX)?;
    let id = ["-journal", "-wal", "-shm"]
        .iter()
        .find_map(|suffix| rest.strip_suffix(suffix))
        .unwrap_or(rest);
    let canonical = Uuid::parse_str(id).is_ok_and(|uuid| uuid.hyphenated().to_string() == id);
    canonical.then(|| &name[..PREFIX.len() + id.len()])
}

/// A derived index directory's entries as GC sees them. Besides `index.db` and
/// `requests.db`, only dead recreation stages and semantic batch stages can be
/// collected with an eligible index: under its verified EX use lock no worker
/// can hold either (#1316, owner 2026-11-25).
#[derive(Default)]
struct GcInventory {
    requests: bool,
    stages: Vec<String>,
    semantic: Vec<String>,
}

/// The shared inventory rule of GC and `gc --report` (#1316). A sidecar of
/// `index.db` or `requests.db` is a hot journal (Decision 0006 §2) and any other
/// unknown name is a skip; so is a directory without `index.db`.
fn gc_inventory(dir: &Path) -> Result<std::result::Result<GcInventory, &'static str>> {
    let mut inventory = GcInventory::default();
    let mut index = false;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else {
            return Ok(Err("unknown_index_entry"));
        };
        let kind = entry.file_type()?;
        match name.as_str() {
            "index.db" => index = true,
            "requests.db" => inventory.requests = true,
            "index.db-journal"
            | "index.db-wal"
            | "index.db-shm"
            | "requests.db-journal"
            | "requests.db-wal"
            | "requests.db-shm" => return Ok(Err("hot_journal")),
            _ if kind.is_file() && index_stage_name(&name).is_some() => {
                inventory.stages.push(name);
            }
            _ if kind.is_dir() && name.starts_with(super::staging::STAGE_PREFIX) => {
                inventory.semantic.push(name);
            }
            _ => return Ok(Err("unknown_index_entry")),
        }
    }
    if !index {
        return Ok(Err("incomplete_index"));
    }
    Ok(Ok(inventory))
}

/// Whether GC's inventory rule admits a directory the inspection found eligible.
fn gc_inventory_skip(dir: &Path) -> Option<&'static str> {
    match gc_inventory(dir) {
        Err(_) => Some("metadata_unreadable"),
        Ok(Err(reason)) => Some(reason),
        Ok(Ok(_)) => None,
    }
}

/// The eligibility a candidate was collected under, or why it was skipped.
pub type GcVerdict = std::result::Result<&'static str, &'static str>;

struct GcAdmitted {
    reason: &'static str,
    dbs: Vec<(PathBuf, (u64, u64))>,
    stages: Vec<(PathBuf, (u64, u64))>,
    semantic: Vec<PathBuf>,
    expected: Vec<String>,
}

/// Only an earlier schema or the exact current layout can reach the unlink boundary.
/// Validation failures skip the candidate. An unlink/sync failure is returned
/// as an error, including when an earlier derived file was already removed.
#[allow(clippy::too_many_arguments)]
fn gc_remove_candidate(
    dir: &Path,
    cache: &Path,
    key: &str,
    now: i64,
    guard: UseGuard,
    current: &WorkspaceIdentity,
    writer: &WriterGuard,
    hook: &mut dyn FnMut(GcStage) -> Result<()>,
) -> Result<GcVerdict> {
    if guard
        .verify_exclusive_path(&dir.with_extension("lock"))
        .is_err()
    {
        return Ok(Err("unsafe_use_lock"));
    }
    let paths = vec![dir.join("index.db"), dir.join("requests.db")];
    let suspended = {
        // A prior skipped inspection may have deferred retirement for a
        // borrower. This exclusive inspection needs its witnesses through the
        // unlink preflight, so defer that retirement until this scope exits.
        let mut registry = super::sqlite_witnesses()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        paths
            .iter()
            .filter(|path| registry.retired.remove(*path))
            .cloned()
            .collect()
    };
    let witnesses = GcInspectionWitnesses {
        guard: &guard,
        paths,
        suspended,
    };
    let producer_state = cache.join("producers").join(key);
    let admit = (|| -> Result<std::result::Result<GcAdmitted, &'static str>> {
        guard.verify_exclusive_path(&dir.with_extension("lock"))?;
        private_dir(dir)?;
        // Unsafe producer state is never removed: skip the candidate.
        match fs::symlink_metadata(&producer_state) {
            Ok(_) => private_dir(&producer_state)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        let inventory = match gc_inventory(dir)? {
            Ok(inventory) => inventory,
            Err(reason) => return Ok(Err(reason)),
        };
        let mut index = readonly_index_db(&dir.join("index.db"))?;
        let tx = index.transaction()?;
        let version: i64 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
        let reason = if !old_index_schema(version) {
            if version != i64::from(super::DATABASE_SCHEMA_VERSION) {
                return Ok(Err("unknown_index_schema"));
            }
            // The cheap root and age test first (#1316); every check below still
            // runs before an eligible candidate is unlinked.
            if let Ok((status, reason)) = root_age_verdict(&tx, key, now)
                && status != "eligible"
            {
                return Ok(Err(reason));
            }
            if super::validate_cache_shape(&tx).is_err() {
                return Ok(Err("unknown_index_shape"));
            }
            if super::validate_supersessions(&tx).is_err() {
                return Ok(Err("invalid_supersession_inventory"));
            }
            let (generation, revision, stats, diagnostics): (String, i64, String, String) = tx.query_row(
            "SELECT index_generation,index_revision,stats,diagnostics FROM index_metadata WHERE singleton=1",
            [], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?;
            let uuid = Uuid::parse_str(&generation)?;
            ensure!(
                !uuid.is_nil() && uuid.to_string() == generation && revision >= 0,
                "GC metadata generation or revision unknown"
            );
            serde_json::from_str::<serde_json::Value>(&stats)?;
            serde_json::from_str::<serde_json::Value>(&diagnostics)?;
            let age: rusqlite::types::Value = tx.query_row(
                "SELECT last_opened_at FROM index_metadata WHERE singleton=1",
                [],
                |row| row.get(0),
            )?;
            ensure!(
                matches!(age, rusqlite::types::Value::Integer(value) if value > 0 && value <= now),
                "GC timestamp unknown or in future"
            );
            drop(tx);
            drop(index);
            // This inspection is fresh under EX.
            let (status, reason) = inspect_index(dir, key, now)?;
            if status != "eligible" {
                return Ok(Err(reason));
            }
            if inventory.requests {
                let mut queue = readonly_index_db(&dir.join("requests.db"))?;
                let tx = queue.transaction()?;
                let index = readonly_index_db(&dir.join("index.db"))?;
                let spelling: String = index.query_row(
                    "SELECT root_spelling FROM index_metadata WHERE singleton=1",
                    [],
                    |r| r.get(0),
                )?;
                super::requests::validate_gc_queue(&tx, &spelling, key)?;
                drop(index);
                drop(tx);
                drop(queue);
            }
            reason
        } else {
            // Close SQLite before the witness loop opens its own handles: closing
            // any other descriptor on a live SQLite file drops its POSIX locks.
            drop(tx);
            drop(index);
            if inventory.requests {
                // Opening registers the queue's witness for the unlink checks.
                drop(readonly_index_db(&dir.join("requests.db"))?);
            }
            "old_schema"
        };
        let mut dbs = Vec::new();
        let mut expected = vec!["index.db".to_owned()];
        if inventory.requests {
            expected.push("requests.db".to_owned());
        }
        for name in &expected {
            let path = dir.join(name);
            let file = open_file_readonly(&path)?;
            let meta = file.metadata()?;
            dbs.push((path, (meta.dev(), meta.ino())));
        }
        // A stage may still be a live SQLite file of this process: identify it by
        // name only and never open (or close) a descriptor on it.
        let mut stages = Vec::new();
        for name in &inventory.stages {
            let path = dir.join(name);
            let meta = fs::symlink_metadata(&path)?;
            stages.push((path, (meta.dev(), meta.ino())));
            expected.push(name.clone());
        }
        let semantic = inventory
            .semantic
            .iter()
            .map(|name| dir.join(name))
            .collect();
        expected.extend(inventory.semantic);
        expected.sort();
        guard.verify()?;
        Ok(Ok(GcAdmitted {
            reason,
            dbs,
            stages,
            semantic,
            expected,
        }))
    })();
    let admitted = match admit {
        Ok(Ok(admitted)) => admitted,
        Ok(Err(reason)) => return Ok(Err(reason)),
        Err(_) => return Ok(Err("unreadable")),
    };
    // Recheck the *entire* directory inventory after SQLite closes, before the
    // first unlink. A new hot journal or unknown entry is always a skip.
    let actual = (|| -> Result<Vec<String>> {
        private_dir(dir)?;
        let mut names = fs::read_dir(dir)?
            .map(|entry| {
                entry?
                    .file_name()
                    .into_string()
                    .map_err(|_| anyhow::anyhow!("non-UTF8 GC entry"))
            })
            .collect::<Result<Vec<_>>>()?;
        names.sort();
        Ok(names)
    })();
    if actual.ok().as_ref() != Some(&admitted.expected) {
        return Ok(Err("inventory_changed"));
    }
    guard.verify()?;
    hook(GcStage::BeforeCandidateUnlink)?;
    current.verify()?;
    writer.verify()?;
    guard.verify()?;
    if !super::gc_unlink_sqlite(
        &admitted.dbs,
        &admitted.stages,
        &guard,
        current,
        writer,
        &mut || hook(GcStage::AfterFirstDbUnlink),
    )? {
        return Ok(Err("sqlite_busy"));
    }
    // Past this boundary every I/O or authority failure is reported; never
    // claim a skip after even one derived inode has been removed.
    current.verify()?;
    writer.verify()?;
    for stage in &admitted.semantic {
        guard.verify()?;
        fs::remove_dir_all(stage)?;
    }
    current.verify()?;
    writer.verify()?;
    fs::remove_dir(dir)?;
    sync_directory(dir.parent().context("GC parent missing")?)?;
    hook(GcStage::AfterParentSync)?;
    current.verify()?;
    writer.verify()?;
    // Still under the candidate's exclusive use lock.
    remove_producer_state(&producer_state)?;
    // Lock path is the final name removed, after the directory is gone.
    drop(witnesses);
    guard.remove_last()?;
    Ok(Ok(admitted.reason))
}

impl TopologyRoots {
    /// The advisory report is never a deletion permit. A verified writer records
    /// its attempt fence before opening any candidate, and its completion only
    /// after the whole scan. Every candidate gets its own nonblocking EX and an
    /// independent current-schema inspection.
    pub fn automatic_gc_at(
        &self,
        current: &WorkspaceIdentity,
        writer: &WriterGuard,
        now_secs: i64,
    ) -> Result<usize> {
        self.automatic_gc_at_with_hook(current, writer, now_secs, &mut |_| Ok(()))
    }

    /// The hourly automatic pass (#1316, owner ruling 2026-11-25). It runs when
    /// the last completed scan (`gc-last-run`) and the last attempt
    /// (`gc-last-attempt`, the crash fence) are both at least an hour old. A pass
    /// that yields or fails records no completion, so the next hourly tick
    /// resumes it.
    #[doc(hidden)]
    pub fn automatic_gc_at_with_hook(
        &self,
        current: &WorkspaceIdentity,
        writer: &WriterGuard,
        now_secs: i64,
        hook: &mut dyn FnMut(GcStage) -> Result<()>,
    ) -> Result<usize> {
        self.gc_admit(current, writer, now_secs)?;
        let schedule = UseGuard::acquire(&self.cache.join("gc-schedule.lock"), true, true)?;
        let (completed_file, completed) = self.read_gc_stamp(GC_COMPLETED_STAMP, now_secs)?;
        if completed.is_some_and(|last| now_secs - last < GC_INTERVAL_SECONDS) {
            return Ok(0);
        }
        let (attempt_file, attempt) = self.read_gc_stamp(GC_ATTEMPT_STAMP, now_secs)?;
        if attempt.is_some_and(|last| now_secs - last < GC_ATTEMPT_FENCE_SECONDS) {
            return Ok(0);
        }
        self.write_gc_stamp(
            GC_ATTEMPT_STAMP,
            attempt_file.as_ref(),
            now_secs,
            &schedule,
            current,
            writer,
            hook,
        )?;
        let report = self.gc_pass(current, writer, now_secs, &schedule, hook)?;
        self.write_gc_stamp(
            GC_COMPLETED_STAMP,
            completed_file.as_ref(),
            now_secs,
            &schedule,
            current,
            writer,
            hook,
        )?;
        Ok(report.collected.len())
    }

    /// `trellis gc --run` (#1316): one pass now, whatever the schedule stamps say,
    /// and with every per-candidate check of the automatic pass. It reads and
    /// writes no stamp, and still excludes a concurrent pass.
    #[doc(hidden)]
    pub fn gc_run_at_with_hook(
        &self,
        current: &WorkspaceIdentity,
        writer: &WriterGuard,
        now_secs: i64,
        hook: &mut dyn FnMut(GcStage) -> Result<()>,
    ) -> Result<GcRunReport> {
        self.gc_admit(current, writer, now_secs)?;
        let schedule = UseGuard::acquire(&self.cache.join("gc-schedule.lock"), true, true)
            .map_err(|error| {
                if error.is::<StorageBusy>() {
                    anyhow::anyhow!("storage_busy: another GC pass is running")
                } else {
                    error
                }
            })?;
        self.gc_pass(current, writer, now_secs, &schedule, hook)
    }

    fn gc_admit(
        &self,
        current: &WorkspaceIdentity,
        writer: &WriterGuard,
        now_secs: i64,
    ) -> Result<()> {
        current.verify()?;
        writer.verify()?;
        ensure!(
            writer.use_guard.path == self.index_use_lock(current),
            "unsafe_index: foreign GC writer"
        );
        writer.belongs_to(current)?;
        ensure!(
            now_secs > 0 && now_secs <= MAX_TRUSTED_SECONDS,
            "invalid GC clock"
        );
        private_dir(&self.cache)
    }

    /// A schedule stamp's open file and its time, if it exists. A malformed
    /// stamp or one later than `now_secs` (a clock rollback) is an error.
    fn read_gc_stamp(&self, name: &str, now_secs: i64) -> Result<(Option<File>, Option<i64>)> {
        let stamp = self.cache.join(name);
        let prior = match fs::symlink_metadata(&stamp) {
            Ok(_) => open_file_readonly(&stamp)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok((None, None)),
            Err(error) => return Err(error.into()),
        };
        let mut bytes = Vec::new();
        (&prior).take(32).read_to_end(&mut bytes)?;
        ensure!(!bytes.is_empty(), "invalid GC stamp: empty existing marker");
        let text = std::str::from_utf8(&bytes)?;
        let last: i64 = text
            .strip_suffix('\n')
            .context("invalid GC stamp")?
            .parse()?;
        ensure!(
            last > 0 && last <= now_secs,
            "invalid GC stamp or clock rollback"
        );
        Ok((Some(prior), Some(last)))
    }

    /// Never truncate the old stamp. A crash before rename leaves its original
    /// inode and fence intact; a crash after rename sees either the old or the
    /// fsynced new stamp.
    #[allow(clippy::too_many_arguments)]
    fn write_gc_stamp(
        &self,
        name: &str,
        prior: Option<&File>,
        now_secs: i64,
        schedule: &UseGuard,
        current: &WorkspaceIdentity,
        writer: &WriterGuard,
        hook: &mut dyn FnMut(GcStage) -> Result<()>,
    ) -> Result<()> {
        let stamp = self.cache.join(name);
        let stage = self.cache.join(format!("{name}.tmp-{}", Uuid::new_v4()));
        let stage_result = (|| -> Result<()> {
            let mut staged = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(&stage)?;
            private_file(&stage, &staged)?;
            staged.write_all(format!("{now_secs}\n").as_bytes())?;
            staged.sync_all()?;
            schedule.verify()?;
            current.verify()?;
            writer.verify()?;
            hook(GcStage::BeforeStampRename)?;
            match prior {
                Some(prior) => private_file(&stamp, prior)?,
                None => ensure!(
                    fs::symlink_metadata(&stamp)
                        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound),
                    "GC stamp appeared after admission"
                ),
            }
            fs::rename(&stage, &stamp)?;
            sync_directory(&self.cache)?;
            Ok(())
        })();
        if stage_result.is_err()
            && let Ok(stage_file) = open_file_readonly(&stage)
        {
            drop(stage_file);
            let _ = fs::remove_file(&stage);
            let _ = sync_directory(&self.cache);
        }
        stage_result
    }

    /// One scan of every other derived index, under the held schedule lock.
    fn gc_pass(
        &self,
        current: &WorkspaceIdentity,
        writer: &WriterGuard,
        now_secs: i64,
        schedule: &UseGuard,
        hook: &mut dyn FnMut(GcStage) -> Result<()>,
    ) -> Result<GcRunReport> {
        schedule.verify()?;
        let mut report = GcRunReport::default();
        let Some(parent) = managed_existing(&self.cache, "indexes")? else {
            return Ok(report);
        };
        for entry in fs::read_dir(&parent)? {
            writer.verify()?;
            current.verify()?;
            let entry = entry?;
            let Ok(key) = entry.file_name().into_string() else {
                continue;
            };
            if !lower_hex(&key, 64) {
                continue;
            }
            if key == current.root_key {
                report.skip(key, "current_checkout");
                continue;
            }
            hook(GcStage::BeforeCandidate)?;
            let path = entry.path();
            let guard =
                match UseGuard::acquire_existing(&parent.join(format!("{key}.lock")), true, true) {
                    Ok(guard) => guard,
                    Err(error) if error.is::<StorageBusy>() => {
                        report.skip(key, "use_lock_busy");
                        continue;
                    }
                    Err(_) => {
                        report.skip(key, "unsafe_use_lock");
                        continue;
                    }
                };
            // Refuse unknown and unsafe entries without creating or recovering files.
            match gc_remove_candidate(
                &path,
                &self.cache,
                &key,
                now_secs,
                guard,
                current,
                writer,
                hook,
            )? {
                Ok(reason) => report.collected.push(DerivedReport {
                    root_key: key,
                    status: "collected",
                    reason,
                }),
                Err(reason) => report.skip(key, reason),
            }
        }
        self.collect_orphan_producer_state(current, writer)?;
        report.collected.sort_by(|a, b| a.root_key.cmp(&b.root_key));
        report.skipped.sort_by(|a, b| a.root_key.cmp(&b.root_key));
        Ok(report)
    }
    /// Producer state whose index is gone: a crash after the index was removed,
    /// or a removal failure past the unlink boundary. The current key is never
    /// an orphan, and an existing index is collected by its own candidate pass.
    /// Without an `indexes/` directory nothing is collected.
    fn collect_orphan_producer_state(
        &self,
        current: &WorkspaceIdentity,
        writer: &WriterGuard,
    ) -> Result<()> {
        let Some(producers) = managed_existing(&self.cache, "producers")? else {
            return Ok(());
        };
        let Some(indexes) = managed_existing(&self.cache, "indexes")? else {
            return Ok(());
        };
        for entry in fs::read_dir(&producers)? {
            writer.verify()?;
            current.verify()?;
            let entry = entry?;
            let Ok(key) = entry.file_name().into_string() else {
                continue;
            };
            if !lower_hex(&key, 64) || key == current.root_key {
                continue;
            }
            // Creates the lock when absent, so an orphan whose lock was
            // removed is still excluded from a concurrent activation.
            let Ok(guard) = UseGuard::acquire(&indexes.join(format!("{key}.lock")), true, true)
            else {
                continue;
            };
            if indexes.join(&key).exists() {
                continue;
            }
            let state = entry.path();
            if private_dir(&state).is_err() {
                guard.remove_last()?;
                continue;
            }
            remove_producer_state(&state)?;
            guard.remove_last()?;
        }
        Ok(())
    }
    pub fn gc_report(&self) -> Result<GcReport> {
        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs() as i64;
        self.gc_report_at(now_secs)
    }
    /// Fixed clock for report tests; production takes one snapshot per invocation.
    pub fn gc_report_at(&self, now_secs: i64) -> Result<GcReport> {
        let mut derived = Vec::new();
        if let Some(parent) = managed_existing(&self.cache, "indexes")? {
            for entry in fs::read_dir(&parent)? {
                let entry = entry?;
                // Index keys are ASCII hex; no non-UTF8 name can be a managed key.
                let Ok(name) = entry.file_name().into_string() else {
                    continue;
                };
                if !lower_hex(&name, 64) {
                    continue;
                }
                let lock = parent.join(format!("{name}.lock"));
                let (status, reason) = match UseGuard::acquire_existing_readonly_exclusive(&lock) {
                    Err(e) if e.is::<StorageBusy>() => ("busy", "use_lock_busy"),
                    Err(_) => ("unknown", "unsafe_use_lock"),
                    Ok(guard) => {
                        let _witnesses = GcInspectionWitnesses {
                            guard: &guard,
                            paths: vec![entry.path().join("index.db")],
                            suspended: Vec::new(),
                        };
                        let result = inspect_index(&entry.path(), &name, now_secs)
                            .unwrap_or(("unknown", "metadata_unreadable"));
                        // Eligible only if GC's inventory rule would admit it too (#1316).
                        let result = match result {
                            ("eligible", _) => gc_inventory_skip(&entry.path())
                                .map_or(result, |skip| ("unknown", skip)),
                            _ => result,
                        };
                        if guard.verify().is_err() {
                            ("unknown", "unsafe_use_lock")
                        } else {
                            result
                        }
                    }
                };
                derived.push(DerivedReport {
                    root_key: name,
                    status,
                    reason,
                });
            }
            derived.sort_by(|a, b| a.root_key.cmp(&b.root_key));
        }
        Ok(GcReport {
            derived,
            vectors: crate::search_vectors::report_existing(&self.vectors_db())?,
        })
    }
}

#[cfg(test)]
pub fn assert_topology_fixture(store: &crate::store::Store, state: &Path) {
    let baseline = store.index_baseline().unwrap();
    assert_eq!(baseline.index_revision, 0);
    assert!(
        store
            .status()
            .unwrap_err()
            .to_string()
            .contains("index_not_ready")
    );
    let identity = WorkspaceIdentity::discover(
        Some(Path::new(&store.workspace_root)),
        Path::new(&store.workspace_root),
    )
    .unwrap();
    let roots = TopologyRoots::isolated_for_tests(state.join("cache"), state.join("data"));
    let index = roots.index_dir(&identity);
    assert_eq!(index.parent().unwrap(), state.join("cache/indexes"));
    for path in [&roots.cache, &roots.cache.join("indexes"), &index] {
        private_dir(path).unwrap();
    }
    for path in [roots.index_db(&identity), roots.index_use_lock(&identity)] {
        let file = open_file(&path, false).unwrap();
        private_file(&path, &file).unwrap();
    }
    assert!(
        !roots.data.exists(),
        "fixture open must not create retired durable state"
    );
    let shared =
        UseGuard::acquire_existing(&roots.index_use_lock(&identity), false, false).unwrap();
    assert!(UseGuard::acquire_existing(&roots.index_use_lock(&identity), true, true).is_err());
    drop(shared);
}

#[cfg(test)]
mod git_directory_tests {
    use super::*;

    #[test]
    fn ownership_mismatch_names_path_uids_and_remedy() {
        let path = Path::new("/checkout/.git");
        let error = check_git_dir_owner(path, 1234, 5678).unwrap_err();
        assert_eq!(
            error.to_string(),
            "unsafe Git directory: /checkout/.git is owned by UID 1234, but Trellis's effective \
             UID is 5678; run Trellis as the directory owner or correct the directory's ownership \
             if appropriate"
        );
        assert!(check_git_dir_owner(path, 1234, 1234).is_ok());
    }

    #[test]
    fn git_directory_checks_name_non_directory_target() {
        let checkout = tempfile::tempdir().unwrap();
        let root = checkout.path().canonicalize().unwrap();
        let git = root.join("git-dir");
        fs::create_dir(&git).unwrap();
        fs::write(root.join(".git"), "gitdir: git-dir\n").unwrap();
        let identity = WorkspaceIdentity::discover_unattached(Some(&root), &root).unwrap();

        fs::remove_dir(&git).unwrap();
        File::create(&git).unwrap();

        let expected = format!("unsafe Git directory: {} is not a directory", git.display());
        assert_eq!(
            WorkspaceIdentity::discover_unattached(Some(&root), &root)
                .unwrap_err()
                .to_string(),
            expected
        );
        assert_eq!(
            identity
                .attach_existing_marker_readonly()
                .unwrap_err()
                .to_string(),
            expected
        );
        assert_eq!(
            marker_at(&git, &mut |_| Ok(())).unwrap_err().to_string(),
            expected
        );
    }
}

#[cfg(test)]
mod gc_schema_race_tests {
    use super::*;
    use std::{
        cell::RefCell,
        fs,
        os::unix::fs::PermissionsExt,
        time::{SystemTime, UNIX_EPOCH},
    };

    #[test]
    fn extra_view_after_readonly_open_before_snapshot_never_attests_gc_or_deletion() {
        let state = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let identity = WorkspaceIdentity::discover(Some(work.path()), work.path()).unwrap();
        let roots = TopologyRoots::isolated_for_tests(
            state.path().join("cache"),
            state.path().join("data"),
        );
        let store = crate::store::Store::open_for_tests(state.path(), work.path()).unwrap();
        let pin = store.index_baseline().unwrap();
        let path = roots.index_db(&identity);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        // Eligible by age, so the shape check (after the cheap test, #1316) decides.
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute(
                "UPDATE index_metadata SET last_opened_at=?1",
                [now - 30 * 24 * 60 * 60],
            )
            .unwrap();
        let after_external = RefCell::new(None);
        let refused = inspect_index_with_open_hook(
            &roots.index_dir(&identity),
            &identity.root_key,
            now,
            |_checked_readonly| {
                // The readonly connection has already checked journal/permissions;
                // this second SQLite connection changes the schema before its snapshot.
                let attacker = rusqlite::Connection::open(&path)?;
                attacker.execute_batch("CREATE VIEW gc_after_admission AS SELECT 1")?;
                drop(attacker);
                *after_external.borrow_mut() = Some(fs::read(&path)?);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(refused, ("unknown", "unknown_index_shape"));
        let ddl_bytes = after_external.into_inner().unwrap();
        assert_eq!(
            fs::read(&path).unwrap(),
            ddl_bytes,
            "read-only GC must not write after external VIEW creation"
        );
        let derived = roots.gc_report_at(now).unwrap().derived;
        assert_eq!(derived.len(), 1);
        assert_eq!(
            (derived[0].status, derived[0].reason),
            ("unknown", "unknown_index_shape")
        );
        assert_eq!(
            fs::read(&path).unwrap(),
            ddl_bytes,
            "GC report must not change attacker-created VIEW or index bytes"
        );
        let attacker = rusqlite::Connection::open(&path).unwrap();
        let (schema, marker, generation, revision): (i64,String,String,i64) = attacker.query_row(
            "SELECT schema_version,extractor_version,index_generation,index_revision FROM index_metadata", [],
            |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).unwrap();
        assert_eq!(
            (schema, marker.as_str(), generation, revision),
            (
                i64::from(crate::store::DATABASE_SCHEMA_VERSION),
                "native-v6-delta-v1",
                pin.index_generation.to_string(),
                pin.index_revision as i64
            )
        );
        assert!(
            store
                .status()
                .unwrap_err()
                .to_string()
                .contains("incompatible_index")
        );
    }

    /// #253: an earlier schema is deleted whatever its layout, root or age,
    /// while the in-use and directory-inventory fences still apply.
    #[test]
    fn old_schema_index_is_collected_regardless_of_layout_root_or_age() {
        let now = 1_800_000_000_i64;
        for version in [1_i64, 8, 9, 12, 13] {
            let state = tempfile::tempdir().unwrap();
            let work = tempfile::tempdir().unwrap();
            let roots = TopologyRoots::isolated_for_tests(
                state.path().join("cache"),
                state.path().join("data"),
            );
            let identity = WorkspaceIdentity::discover(Some(work.path()), work.path()).unwrap();
            drop(crate::store::Store::open_for_tests(state.path(), work.path()).unwrap());
            let dir = roots.index_dir(&identity);
            let path = roots.index_db(&identity);
            let stale = fs::symlink_metadata(&path).unwrap();
            let ex =
                UseGuard::acquire_existing(&roots.index_use_lock(&identity), true, true).unwrap();
            fs::remove_file(&path).unwrap();
            crate::store::release_deleted_sqlite_witness(&path, (stale.dev(), stale.ino()), &ex)
                .unwrap();
            drop(ex);
            // A live root and no metadata at all: only the version counts.
            let db = rusqlite::Connection::open(&path).unwrap();
            db.execute_batch("CREATE TABLE anything(x)").unwrap();
            db.pragma_update(None, "user_version", version).unwrap();
            drop(db);
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
            assert_eq!(
                inspect_index(&dir, &identity.root_key, now).unwrap(),
                ("eligible", "old_schema"),
                "v{version}"
            );
            let other = tempfile::tempdir().unwrap();
            drop(crate::store::Store::open_for_tests(state.path(), other.path()).unwrap());
            let current = WorkspaceIdentity::discover(Some(other.path()), other.path()).unwrap();
            let writer = roots
                .writer(Arc::new(current.verified_clone().unwrap()))
                .unwrap();
            let remove = || {
                let guard =
                    UseGuard::acquire_existing(&roots.index_use_lock(&identity), true, true)
                        .unwrap();
                gc_remove_candidate(
                    &dir,
                    &roots.cache,
                    &identity.root_key,
                    now,
                    guard,
                    &current,
                    &writer,
                    &mut |_| Ok(()),
                )
                .unwrap()
            };
            if version == 12 {
                let before = fs::read(&path).unwrap();
                // A borrowed SQLite inode blocks deletion.
                let borrowed =
                    crate::store::retained_sqlite_file(&path, false, false, false).unwrap();
                assert_eq!(
                    remove(),
                    Err("sqlite_busy"),
                    "borrowed witness must block v{version} deletion"
                );
                drop(borrowed);
                // So does a hot journal: the directory inventory is not exact.
                let journal = path.with_file_name("index.db-journal");
                fs::write(&journal, b"hot-journal-sentinel").unwrap();
                assert_eq!(
                    remove(),
                    Err("hot_journal"),
                    "journal must block v{version} deletion"
                );
                assert_eq!(fs::read(&journal).unwrap(), b"hot-journal-sentinel");
                fs::remove_file(journal).unwrap();
                assert_eq!(fs::read(&path).unwrap(), before);
            }
            assert_eq!(remove(), Ok("old_schema"), "v{version}");
            assert!(!path.exists() && !dir.exists(), "v{version}");
        }
    }

    /// #1316: a stage this process still holds (a witness) makes the candidate
    /// skip before any unlink; a dead one is collected (tests/core/topology.rs).
    #[test]
    fn held_recreation_stage_blocks_collection() {
        let now = 1_800_000_000_i64;
        let state = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let roots = TopologyRoots::isolated_for_tests(
            state.path().join("cache"),
            state.path().join("data"),
        );
        let identity = WorkspaceIdentity::discover(Some(work.path()), work.path()).unwrap();
        drop(roots.index_use(&identity).unwrap());
        let dir = roots.index_dir(&identity);
        let path = roots.index_db(&identity);
        let db = rusqlite::Connection::open(&path).unwrap();
        db.pragma_update(None, "user_version", 7_i64).unwrap();
        drop(db);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let stage = dir.join(format!("index.db.tmp-{}", Uuid::new_v4()));
        fs::write(&stage, b"stage").unwrap();
        let other = tempfile::tempdir().unwrap();
        drop(crate::store::Store::open_for_tests(state.path(), other.path()).unwrap());
        let current = WorkspaceIdentity::discover(Some(other.path()), other.path()).unwrap();
        let writer = roots
            .writer(Arc::new(current.verified_clone().unwrap()))
            .unwrap();
        let remove = || {
            let guard =
                UseGuard::acquire_existing(&roots.index_use_lock(&identity), true, true).unwrap();
            gc_remove_candidate(
                &dir,
                &roots.cache,
                &identity.root_key,
                now,
                guard,
                &current,
                &writer,
                &mut |_| Ok(()),
            )
            .unwrap()
        };
        // A witness stays registered while its owner holds the stage; only
        // the owner's own cleanup releases it.
        drop(crate::store::retained_sqlite_file(&stage, false, false, false).unwrap());
        let before = fs::read(&path).unwrap();
        assert_eq!(remove(), Err("sqlite_busy"));
        assert_eq!(fs::read(&stage).unwrap(), b"stage");
        assert_eq!(fs::read(&path).unwrap(), before);
    }

    #[test]
    fn old_schema_report_is_eligible_and_writes_nothing() {
        let state = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let roots = TopologyRoots::isolated_for_tests(
            state.path().join("cache"),
            state.path().join("data"),
        );
        let store = crate::store::Store::open_for_tests(state.path(), work.path()).unwrap();
        drop(store);
        let identity = WorkspaceIdentity::discover(Some(work.path()), work.path()).unwrap();
        let path = roots.index_db(&identity);
        let db = rusqlite::Connection::open(&path).unwrap();
        db.pragma_update(None, "user_version", 7_i64).unwrap();
        drop(db);
        let before = fs::read(&path).unwrap();
        let report = roots.gc_report_at(1_800_000_000).unwrap();
        assert_eq!(report.derived.len(), 1);
        assert_eq!(
            (report.derived[0].status, report.derived[0].reason),
            ("eligible", "old_schema")
        );
        assert_eq!(fs::read(&path).unwrap(), before);
    }

    #[test]
    fn exact_v20_gc_candidate_survives_unknown_busy_then_deletes_after_fences_clear() {
        let state = tempfile::tempdir().unwrap();
        let candidate_root = tempfile::tempdir().unwrap();
        let current_root = tempfile::tempdir().unwrap();
        let roots = TopologyRoots::isolated_for_tests(
            state.path().join("cache"),
            state.path().join("data"),
        );
        let candidate =
            WorkspaceIdentity::discover(Some(candidate_root.path()), candidate_root.path())
                .unwrap();
        let current =
            WorkspaceIdentity::discover(Some(current_root.path()), current_root.path()).unwrap();
        drop(crate::store::Store::open_for_tests(state.path(), candidate_root.path()).unwrap());
        drop(crate::store::Store::open_for_tests(state.path(), current_root.path()).unwrap());
        let now = 1_800_000_000_i64;
        let path = roots.index_db(&candidate);
        let dir = roots.index_dir(&candidate);
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute(
            "UPDATE index_metadata SET last_opened_at=?1",
            [now - 31 * 86_400],
        )
        .unwrap();
        drop(db);
        let writer = roots
            .writer(Arc::new(current.verified_clone().unwrap()))
            .unwrap();
        assert_eq!(
            inspect_index(&dir, &candidate.root_key, now).unwrap(),
            ("eligible", "age_30_days")
        );
        let busy_guard =
            UseGuard::acquire_existing(&roots.index_use_lock(&candidate), true, true).unwrap();
        assert_eq!(
            roots
                .gc_report_at(now)
                .unwrap()
                .derived
                .into_iter()
                .find(|entry| entry.root_key == candidate.root_key)
                .unwrap()
                .status,
            "busy"
        );
        drop(busy_guard);
        let journal = path.with_file_name("index.db-journal");
        fs::write(&journal, b"hot-journal-sentinel").unwrap();
        let guard =
            UseGuard::acquire_existing(&roots.index_use_lock(&candidate), true, true).unwrap();
        assert_eq!(
            gc_remove_candidate(
                &dir,
                &roots.cache,
                &candidate.root_key,
                now,
                guard,
                &current,
                &writer,
                &mut |_| Ok(())
            )
            .unwrap(),
            Err("hot_journal")
        );
        assert!(path.exists());
        fs::remove_file(journal).unwrap();
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch("CREATE VIEW unknown_gc_shape AS SELECT 1")
            .unwrap();
        drop(db);
        let guard =
            UseGuard::acquire_existing(&roots.index_use_lock(&candidate), true, true).unwrap();
        assert_eq!(
            gc_remove_candidate(
                &dir,
                &roots.cache,
                &candidate.root_key,
                now,
                guard,
                &current,
                &writer,
                &mut |_| Ok(())
            )
            .unwrap(),
            Err("unknown_index_shape")
        );
        assert_eq!(
            inspect_index(&dir, &candidate.root_key, now).unwrap(),
            ("unknown", "unknown_index_shape")
        );
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch("DROP VIEW unknown_gc_shape").unwrap();
        drop(db);
        assert_eq!(roots.automatic_gc_at(&current, &writer, now).unwrap(), 1);
        assert!(!path.exists());
        assert!(!dir.exists());
    }

    #[test]
    fn stale_v8_extractor_marker_is_refused_without_gc_writes_or_deletion() {
        let state = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let identity = WorkspaceIdentity::discover(Some(work.path()), work.path()).unwrap();
        let roots = TopologyRoots::isolated_for_tests(
            state.path().join("cache"),
            state.path().join("data"),
        );
        let store = crate::store::Store::open_for_tests(state.path(), work.path()).unwrap();
        let pin = store.index_baseline().unwrap();
        let dir = roots.index_dir(&identity);
        let path = roots.index_db(&identity);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        assert_eq!(
            inspect_index(&dir, &identity.root_key, now).unwrap(),
            ("unknown", "recent_open"),
            "genuine current-v20 cache must pass GC admission"
        );

        let attacker = rusqlite::Connection::open(&path).unwrap();
        attacker
            .execute_batch("PRAGMA ignore_check_constraints=ON; UPDATE index_metadata SET extractor_version='native-v4' WHERE singleton=1")
            .unwrap();
        assert_eq!(attacker.changes(), 1);
        let (schema, marker, generation, revision): (i64, String, String, i64) = attacker
            .query_row(
                "SELECT schema_version,extractor_version,index_generation,index_revision FROM index_metadata WHERE singleton=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(
            (schema, marker.as_str(), generation, revision),
            (
                i64::from(crate::store::DATABASE_SCHEMA_VERSION),
                "native-v4",
                pin.index_generation.to_string(),
                pin.index_revision as i64
            )
        );
        drop(attacker);

        let footprint = || {
            [
                path.clone(),
                dir.join("index.db-wal"),
                dir.join("index.db-shm"),
                dir.join("index.db-journal"),
            ]
            .map(|p| {
                let bytes = if p.try_exists().unwrap() {
                    Some(fs::read(&p).unwrap())
                } else {
                    None
                };
                (p, bytes)
            })
        };
        let attacked_bytes = footprint();
        assert!(attacked_bytes[0].1.is_some());
        assert!(attacked_bytes[1..].iter().all(|(_, bytes)| bytes.is_none()));
        let refused = inspect_index(&dir, &identity.root_key, now).unwrap_err();
        assert!(
            refused.to_string().contains("incompatible index identity"),
            "{refused:#}"
        );
        assert_eq!(
            footprint(),
            attacked_bytes,
            "inspection must not write DB or sidecars"
        );
        let derived = roots.gc_report_at(now).unwrap().derived;
        assert_eq!(derived.len(), 1);
        assert_eq!(derived[0].root_key, identity.root_key);
        assert_eq!(
            (derived[0].status, derived[0].reason),
            ("unknown", "metadata_unreadable")
        );
        assert!(dir.exists(), "GC report must not delete rejected index");
        assert_eq!(
            footprint(),
            attacked_bytes,
            "GC report must not write DB or sidecars"
        );
    }

    #[test]
    fn root_loss_requires_proven_pathname_change_not_arbitrary_io_failure() {
        let root = tempfile::tempdir().unwrap();
        let identity = WorkspaceIdentity::discover(Some(root.path()), root.path()).unwrap();
        assert!(!identity.root_path_replaced().unwrap());
        let denied = identity.root_path_replaced_from(Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "injected metadata refusal",
        )));
        assert_eq!(denied.unwrap_err().to_string(), "injected metadata refusal");
        assert!(
            identity
                .root_path_replaced_from(Err(std::io::Error::from(std::io::ErrorKind::NotFound)))
                .unwrap()
        );
    }
}

#[cfg(test)]
mod gc_final_witness_tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn has_witness(path: &Path) -> bool {
        crate::store::sqlite_witnesses()
            .lock()
            .unwrap()
            .by_path
            .contains_key(path)
    }

    #[test]
    fn automatic_gc_retries_after_borrowed_witness_is_released() {
        for old_schema in [false, true] {
            let state = tempfile::tempdir().unwrap();
            let candidate_root = tempfile::tempdir().unwrap();
            let current_root = tempfile::tempdir().unwrap();
            let candidate =
                crate::store::Store::open_for_tests(state.path(), candidate_root.path()).unwrap();
            if !old_schema {
                candidate
                    .enqueue_request(
                        &crate::model::IndexOptions::new(candidate_root.path().to_owned()),
                        None,
                    )
                    .unwrap();
            }
            let roots = candidate.roots.clone();
            let identity = candidate.identity.verified_clone().unwrap();
            let index = roots.index_db(&identity);
            let queue = roots.requests_db(&identity);
            candidate.retire_checkout_sqlite_witnesses();
            drop(candidate);
            if old_schema {
                let db = rusqlite::Connection::open(&index).unwrap();
                db.pragma_update(None, "user_version", 1).unwrap();
            }
            let current =
                crate::store::Store::open_for_tests(state.path(), current_root.path()).unwrap();
            let writer = roots
                .writer(Arc::new(current.identity.verified_clone().unwrap()))
                .unwrap();
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs() as i64
                + 31 * 86_400;
            let borrowed_path = if old_schema { &index } else { &queue };
            let before = fs::read(&index).unwrap();
            let queue_before = (!old_schema).then(|| fs::read(&queue).unwrap());
            let lock_inode = fs::metadata(roots.index_use_lock(&identity)).unwrap().ino();
            let mut borrower = None;
            let mut hits = 0;
            let removed = roots
                .automatic_gc_at_with_hook(&current.identity, &writer, now, &mut |stage| {
                    if stage == GcStage::BeforeCandidateUnlink {
                        hits += 1;
                        borrower = Some(crate::store::retained_sqlite_file(
                            borrowed_path,
                            false,
                            false,
                            false,
                        )?);
                    }
                    Ok(())
                })
                .unwrap();
            assert_eq!((removed, hits), (0, 1));
            assert_eq!(fs::read(&index).unwrap(), before);
            if let Some(bytes) = &queue_before {
                assert_eq!(&fs::read(&queue).unwrap(), bytes);
            }
            assert_eq!(
                fs::metadata(roots.index_use_lock(&identity)).unwrap().ino(),
                lock_inode
            );
            {
                let registry = crate::store::sqlite_witnesses().lock().unwrap();
                assert!(registry.by_path.contains_key(borrowed_path));
                assert!(registry.retired.contains(borrowed_path));
                assert!(
                    registry
                        .live
                        .keys()
                        .all(|(path, _, _)| path != borrowed_path)
                );
            }
            drop(borrower);
            assert!(has_witness(borrowed_path));
            let mut retry_hit = 0;
            let removed = roots
                .automatic_gc_at_with_hook(&current.identity, &writer, now + 86_400, &mut |stage| {
                    if stage == GcStage::BeforeCandidateUnlink {
                        retry_hit += 1;
                        assert!(has_witness(&index));
                        if !old_schema {
                            assert!(has_witness(&queue));
                        }
                    }
                    Ok(())
                })
                .unwrap();
            assert_eq!(
                (removed, retry_hit),
                (1, 1),
                "retry failed for old_schema={old_schema}"
            );
            assert!(!index.exists() && !queue.exists());
            assert!(!has_witness(&index) && !has_witness(&queue));
            assert!(!roots.index_use_lock(&identity).exists());
            drop(writer);
            current.retire_checkout_sqlite_witnesses();
            drop(current);
        }
    }

    #[test]
    fn gc_lost_guard_restores_suspended_retirement_without_closing_witnesses() {
        use std::os::fd::AsRawFd;

        let state = tempfile::tempdir().unwrap();
        let candidate_root = tempfile::tempdir().unwrap();
        let current_root = tempfile::tempdir().unwrap();
        let candidate =
            crate::store::Store::open_for_tests(state.path(), candidate_root.path()).unwrap();
        candidate
            .enqueue_request(
                &crate::model::IndexOptions::new(candidate_root.path().to_owned()),
                None,
            )
            .unwrap();
        let roots = candidate.roots.clone();
        let identity = candidate.identity.verified_clone().unwrap();
        let index = roots.index_db(&identity);
        let queue = roots.requests_db(&identity);
        let lock = roots.index_use_lock(&identity);
        let moved_lock = lock.with_extension("fault-injection");
        candidate.retire_checkout_sqlite_witnesses();
        drop(candidate);
        let current =
            crate::store::Store::open_for_tests(state.path(), current_root.path()).unwrap();
        let writer = roots
            .writer(Arc::new(current.identity.verified_clone().unwrap()))
            .unwrap();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64
            + 31 * 86_400;
        let mut borrower = None;
        let mut hits = 0;
        assert_eq!(
            roots
                .automatic_gc_at_with_hook(&current.identity, &writer, now, &mut |stage| {
                    if stage == GcStage::BeforeCandidateUnlink {
                        hits += 1;
                        borrower = Some(crate::store::retained_sqlite_file(
                            &index, false, false, false,
                        )?);
                    }
                    Ok(())
                })
                .unwrap(),
            0
        );
        assert_eq!(hits, 1);
        drop(borrower);
        {
            let registry = crate::store::sqlite_witnesses().lock().unwrap();
            assert!(registry.retired.contains(&index));
            assert!(!registry.retired.contains(&queue));
        }
        let mut descriptors = None;
        let error = roots
            .automatic_gc_at_with_hook(&current.identity, &writer, now + 86_400, &mut |stage| {
                if stage == GcStage::BeforeCandidateUnlink {
                    let mut registry = crate::store::sqlite_witnesses().lock().unwrap();
                    assert!(!registry.retired.contains(&index));
                    descriptors = Some((
                        registry.by_path[&index][0].as_raw_fd(),
                        registry.by_path[&queue][0].as_raw_fd(),
                    ));
                    // A later retirement request must survive restoration too.
                    registry.retired.insert(queue.clone());
                    drop(registry);
                    fs::rename(&lock, &moved_lock)?;
                }
                Ok(())
            })
            .unwrap_err();
        assert!(!error.to_string().is_empty());
        let (index_fd, queue_fd) = descriptors.expect("fault hook reached");
        {
            let registry = crate::store::sqlite_witnesses().lock().unwrap();
            assert!(
                registry.retired.contains(&index),
                "prior retirement request was lost"
            );
            assert!(
                registry.retired.contains(&queue),
                "later retirement request was lost"
            );
            assert_eq!(registry.by_path[&index][0].as_raw_fd(), index_fd);
            assert_eq!(registry.by_path[&queue][0].as_raw_fd(), queue_fd);
            assert!(unsafe { libc::fcntl(index_fd, libc::F_GETFD) } >= 0);
            assert!(unsafe { libc::fcntl(queue_fd, libc::F_GETFD) } >= 0);
        }
        fs::rename(&moved_lock, &lock).unwrap();
        let guard = UseGuard::acquire_existing(&lock, true, true).unwrap();
        for path in [&index, &queue] {
            drop(
                crate::store::protected_sqlite_open(
                    path,
                    rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
                        | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
                )
                .unwrap(),
            );
            assert!(!has_witness(path));
        }
        drop(guard);
        drop(writer);
        current.retire_checkout_sqlite_witnesses();
        drop(current);
    }

    #[test]
    fn report_failure_retires_witness_opened_before_sidecar_check() {
        let state = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open_for_tests(state.path(), root.path()).unwrap();
        let roots = store.roots.clone();
        let path = roots.index_db(&store.identity);
        store.retire_checkout_sqlite_witnesses();
        drop(store);
        assert!(!has_witness(&path));
        let sidecar = path.with_file_name("index.db-journal");
        fs::write(&sidecar, b"journal").unwrap();
        let report = roots.gc_report_at(1_800_000_000).unwrap();
        assert_eq!(report.derived.len(), 1);
        assert_eq!(
            (report.derived[0].status, report.derived[0].reason),
            ("unknown", "metadata_unreadable")
        );
        assert!(!has_witness(&path));
        assert_eq!(fs::read(sidecar).unwrap(), b"journal");
    }

    #[test]
    fn automatic_gc_retires_witness_when_recent_candidate_is_skipped() {
        let state = tempfile::tempdir().unwrap();
        let candidate_root = tempfile::tempdir().unwrap();
        let current_root = tempfile::tempdir().unwrap();
        let candidate =
            crate::store::Store::open_for_tests(state.path(), candidate_root.path()).unwrap();
        let roots = candidate.roots.clone();
        let path = roots.index_db(&candidate.identity);
        candidate.retire_checkout_sqlite_witnesses();
        drop(candidate);
        assert!(!has_witness(&path));
        let current =
            crate::store::Store::open_for_tests(state.path(), current_root.path()).unwrap();
        let writer = roots
            .writer(Arc::new(current.identity.verified_clone().unwrap()))
            .unwrap();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        assert_eq!(
            roots
                .automatic_gc_at(&current.identity, &writer, now)
                .unwrap(),
            0
        );
        assert!(path.exists());
        assert!(!has_witness(&path));
        drop(writer);
        current.retire_checkout_sqlite_witnesses();
        drop(current);
    }

    #[test]
    fn automatic_gc_error_retires_index_and_queue_witnesses() {
        let state = tempfile::tempdir().unwrap();
        let candidate_root = tempfile::tempdir().unwrap();
        let current_root = tempfile::tempdir().unwrap();
        let candidate =
            crate::store::Store::open_for_tests(state.path(), candidate_root.path()).unwrap();
        candidate
            .enqueue_request(
                &crate::model::IndexOptions::new(candidate_root.path().to_owned()),
                None,
            )
            .unwrap();
        let roots = candidate.roots.clone();
        let index = roots.index_db(&candidate.identity);
        let queue = candidate.request_db_path();
        let candidate_identity = candidate.identity.verified_clone().unwrap();
        candidate.retire_checkout_sqlite_witnesses();
        drop(candidate);
        assert!(!has_witness(&index) && !has_witness(&queue));
        let current =
            crate::store::Store::open_for_tests(state.path(), current_root.path()).unwrap();
        let writer = roots
            .writer(Arc::new(current.identity.verified_clone().unwrap()))
            .unwrap();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64
            + 31 * 86_400;
        let error = roots
            .automatic_gc_at_with_hook(&current.identity, &writer, now, &mut |stage| {
                if stage == GcStage::BeforeCandidateUnlink {
                    anyhow::bail!("injected pre-unlink error");
                }
                Ok(())
            })
            .unwrap_err();
        assert!(error.to_string().contains("injected pre-unlink error"));
        assert!(index.exists() && queue.exists());
        assert!(!has_witness(&index) && !has_witness(&queue));
        let queue_before = fs::read(&queue).unwrap();
        let mut hit = 0;
        let error = roots
            .automatic_gc_at_with_hook(&current.identity, &writer, now + 86_400, &mut |stage| {
                if stage == GcStage::AfterFirstDbUnlink {
                    hit += 1;
                    assert!(!index.exists());
                    assert!(queue.exists());
                    anyhow::bail!("injected partial deletion");
                }
                Ok(())
            })
            .unwrap_err();
        assert_eq!(hit, 1);
        assert!(error.to_string().contains("injected partial deletion"));
        assert!(!index.exists());
        assert_eq!(fs::read(&queue).unwrap(), queue_before);
        assert!(roots.index_use_lock(&candidate_identity).exists());
        assert!(!has_witness(&index) && !has_witness(&queue));
        drop(writer);
        current.retire_checkout_sqlite_witnesses();
        drop(current);
    }

    #[test]
    fn inspection_retirement_defers_for_live_connection_and_borrower() {
        let state = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open_for_tests(state.path(), root.path()).unwrap();
        let path = store.roots.index_db(&store.identity);
        let guard =
            UseGuard::acquire_existing(&store.roots.index_use_lock(&store.identity), true, true)
                .unwrap();
        let db = crate::store::protected_sqlite_open(
            &path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .unwrap();
        db.execute_batch(
            "BEGIN IMMEDIATE; UPDATE index_metadata SET last_opened_at=last_opened_at",
        )
        .unwrap();
        drop(GcInspectionWitnesses {
            guard: &guard,
            paths: vec![path.clone()],
            suspended: Vec::new(),
        });
        assert!(has_witness(&path));
        let contender = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "store::live_sqlite_witness_tests::sqlite_lock_contender_child",
                "--nocapture",
            ])
            .env("TRELLIS_LIVE_SQLITE_LOCK_CHILD", &path)
            .env("TRELLIS_LIVE_SQLITE_LOCK_TABLE", "index")
            .output()
            .unwrap();
        assert!(
            contender.status.success(),
            "contender acquired writer lock: {contender:?}"
        );
        let stdout = String::from_utf8_lossy(&contender.stdout);
        assert!(
            stdout.contains("running 1 test"),
            "contender did not run: {stdout}"
        );
        assert!(
            stdout.contains("store::live_sqlite_witness_tests::sqlite_lock_contender_child ... ok"),
            "contender did not complete: {stdout}"
        );
        db.execute_batch("COMMIT").unwrap();
        drop(db);
        assert!(!has_witness(&path));

        let borrower = crate::store::retained_sqlite_file(&path, false, false, false).unwrap();
        drop(GcInspectionWitnesses {
            guard: &guard,
            paths: vec![path.clone()],
            suspended: Vec::new(),
        });
        assert!(has_witness(&path));
        assert!(borrower.metadata().is_ok());
        drop(borrower);
        // A bare Arc drop does not signal retirement; a later retirement does.
        assert!(has_witness(&path));
        drop(GcInspectionWitnesses {
            guard: &guard,
            paths: vec![path.clone()],
            suspended: Vec::new(),
        });
        assert!(!has_witness(&path));
    }

    #[test]
    fn inspection_retirement_keeps_witness_if_use_lock_identity_is_lost() {
        let state = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open_for_tests(state.path(), root.path()).unwrap();
        let path = store.roots.index_db(&store.identity);
        let lock = store.roots.index_use_lock(&store.identity);
        let guard = UseGuard::acquire_existing(&lock, true, true).unwrap();
        let moved = lock.with_extension("moved");
        fs::rename(&lock, &moved).unwrap();
        drop(GcInspectionWitnesses {
            guard: &guard,
            paths: vec![path.clone()],
            suspended: Vec::new(),
        });
        assert!(has_witness(&path));
        fs::rename(&moved, &lock).unwrap();
        drop(GcInspectionWitnesses {
            guard: &guard,
            paths: vec![path.clone()],
            suspended: Vec::new(),
        });
        assert!(!has_witness(&path));
    }

    #[test]
    fn borrowed_and_live_sqlite_witnesses_skip_at_final_unlink_without_close() {
        let state = tempfile::tempdir().unwrap();
        let current_root = tempfile::tempdir().unwrap();
        let candidate_root = tempfile::tempdir().unwrap();
        let roots = TopologyRoots::isolated_for_tests(
            state.path().join("cache"),
            state.path().join("data"),
        );
        let current =
            WorkspaceIdentity::discover(Some(current_root.path()), current_root.path()).unwrap();
        let candidate =
            WorkspaceIdentity::discover(Some(candidate_root.path()), candidate_root.path())
                .unwrap();
        drop(crate::store::Store::open_for_tests(state.path(), current_root.path()).unwrap());
        drop(crate::store::Store::open_for_tests(state.path(), candidate_root.path()).unwrap());
        drop(
            roots
                .writer(Arc::new(candidate.verified_clone().unwrap()))
                .unwrap(),
        );
        let writer = roots
            .writer(Arc::new(current.verified_clone().unwrap()))
            .unwrap();
        let now = 1_800_000_000_i64;
        let path = roots.index_db(&candidate);
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute(
                "UPDATE index_metadata SET last_opened_at=?1",
                [now - 31 * 24 * 60 * 60],
            )
            .unwrap();
        let before = fs::read(&path).unwrap();
        let mut borrowed = None;
        let mut hit = 0;
        let result = roots.automatic_gc_at_with_hook(&current, &writer, now, &mut |stage| {
            if stage == GcStage::BeforeCandidateUnlink {
                hit += 1;
                borrowed = Some(crate::store::retained_sqlite_file(
                    &path, false, false, false,
                )?);
            }
            Ok(())
        });
        assert_eq!(hit, 1);
        assert_eq!(
            result.unwrap(),
            0,
            "borrowed witness must skip, not fail or delete"
        );
        assert_eq!(fs::read(&path).unwrap(), before);
        assert!(borrowed.as_ref().unwrap().metadata().unwrap().nlink() == 1);
        drop(borrowed);

        let mut live = None;
        let mut hit = 0;
        let result =
            roots.automatic_gc_at_with_hook(&current, &writer, now + 86_400, &mut |stage| {
                if stage == GcStage::BeforeCandidateUnlink {
                    hit += 1;
                    live = Some(crate::store::protected_sqlite_open(
                        &path,
                        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
                            | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
                    )?);
                }
                Ok(())
            });
        assert_eq!(hit, 1);
        assert_eq!(
            result.unwrap(),
            0,
            "live SQLite connection must skip, not delete"
        );
        let db = live.as_ref().unwrap();
        assert_eq!(
            db.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))
                .unwrap(),
            i64::from(crate::store::DATABASE_SCHEMA_VERSION)
        );
        drop(live);
        assert_eq!(fs::read(&path).unwrap(), before);
        assert!(roots.index_use_lock(&candidate).exists());
    }
}
