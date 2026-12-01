//! Private producer state under `<cache>/producers/<root-key>/` (D2): run
//! directories with their `run.json` record, pickup directories, `pickup.json`,
//! phase cleanup, retention and the crash sweep. Paths come from
//! `TopologyRoots::producer_state_dir`.

use crate::process_info;
use crate::store::topology::{TopologyRoots, WorkspaceIdentity};
use crate::{
    producer_profiles::TrustProfile,
    producer_records::{
        Diagnostics, GroupStatus, PRODUCER_STATE_CORRUPT, ProcessIdentity, UNSAFE_STATE,
    },
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs,
    io::Write,
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

/// The most an approval record may hold.
pub const MAX_APPROVAL_BYTES: u64 = 64 * 1024;
/// Terminal run records kept per root key.
pub const RETAINED_RUNS: usize = 10;
/// Directories that exist only while the producer phase is running.
const PHASE_DIRS: [&str; 7] = [
    "worktree",
    "bin",
    "home",
    "tmp",
    "target",
    "producer-config",
    "logs",
];
/// Directories that survive until the generated import request is terminal.
const IMPORT_DIRS: [&str; 3] = ["out", "snapshot", "batch"];

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RunState {
    Materializing,
    Running,
    WritingBatch,
    Importing,
    Done,
    Failed,
    Cancelled,
}

impl RunState {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Cancelled)
    }
}

/// Who asked for a run: an operator command, or the checkout's automatic re-run owner (#660).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RunOrigin {
    /// Every run before #660 was manual, so a record without `origin` reads as this.
    #[default]
    Manual,
    Auto,
}

/// The daemon that owns a run, identified by PID and start time.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DaemonIdentity {
    pub pid: i32,
    pub start_time: u64,
}

impl DaemonIdentity {
    pub fn current() -> Self {
        let pid = std::process::id() as i32;
        Self {
            pid,
            start_time: process_info::start_time(pid).unwrap_or(0),
        }
    }
}

/// `run.json`: one owner rewrites it atomically at every transition.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RunRecord {
    pub version: u32,
    pub run_id: String,
    pub producer: String,
    pub trust_profile: TrustProfile,
    pub plan_sha256: String,
    pub source_revision: String,
    pub state: RunState,
    pub outcome: Option<String>,
    pub error_code: Option<String>,
    pub daemon: DaemonIdentity,
    pub process: Option<ProcessIdentity>,
    pub request_id: Option<String>,
    pub created_at: u64,
    pub finished_at: Option<u64>,
    pub diagnostics: Option<Diagnostics>,
    /// What was established about the producer's process group once Trellis stopped owning
    /// it; `None` while the producer runs or when none was started.
    pub group_status: Option<GroupStatus>,
    /// Why the run failed, for a failed or cancelled run with diagnostics (#967).
    #[serde(default)]
    pub failure: Option<crate::producer_records::Failure>,
    #[serde(default)]
    pub origin: RunOrigin,
    /// The SHA-256 of the run's effective producer settings (#717), so a delta's admission can
    /// require its base run's settings (#1416 rule 2). `None` on a record written before it.
    #[serde(default)]
    pub settings_sha256: Option<String>,
}

/// `pickup.json` (D6): at most one entry per producer.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PickupConfig {
    pub version: u32,
    pub entries: Vec<PickupEntry>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PickupEntry {
    pub producer: String,
    pub artifact: String,
    pub last_imported: Option<LastImported>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LastImported {
    pub sha256: String,
    pub source_revision: String,
    pub request_id: Option<String>,
    pub state: String,
    pub error_code: Option<String>,
    pub attempted_at: u64,
    /// Consecutive failed attempts for these bytes against this source revision (#811). A
    /// transient retry waits longer after each one.
    #[serde(default)]
    pub failures: u32,
}

/// What a sweep did, for the caller's log and for tests.
#[derive(Debug, Default, Eq, PartialEq)]
pub struct SweepReport {
    pub abandoned_runs: Vec<String>,
    /// Recorded groups of abandoned runs that may still exist. They are never signalled: a
    /// replacement daemon cannot prove it still owns them (owner ruling 2026-11-02, #624).
    pub unestablished_groups: Vec<i32>,
    pub removed_pickups: Vec<String>,
    /// Runs whose record could not be read for a reason other than
    /// corruption; their directories are left in place.
    pub unreadable_runs: Vec<String>,
}

pub fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn generation_id(id: &str) -> Result<&str> {
    ensure!(
        id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
        "invalid_request: generation id"
    );
    Ok(id)
}

/// Existing level of producer state: a real directory, owned by the current
/// user, with no group or world access. Unsafe state is refused, never repaired.
fn check_private(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path).with_context(|| format!("inspect {}", path.display()))?;
    ensure!(
        meta.is_dir()
            && !meta.file_type().is_symlink()
            && meta.uid() == unsafe { libc::geteuid() }
            && meta.mode() & 0o077 == 0,
        "{UNSAFE_STATE}"
    );
    Ok(())
}

fn ensure_private(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            match fs::DirBuilder::new().mode(0o700).create(path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e).with_context(|| format!("create {}", path.display())),
            }
        }
        Err(e) => return Err(e).with_context(|| format!("inspect {}", path.display())),
    }
    check_private(path)
}

/// Whether `path` exists as a private directory; `false` when it is missing. Any other kind
/// of entry, a symlink included, is unsafe state.
fn existing_private(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        _ => check_private(path).map(|()| true),
    }
}

fn remove_tree(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => Err(e),
    }
    .or_else(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            Ok(())
        } else {
            Err(e)
        }
    })
    .with_context(|| format!("remove {}", path.display()))
}

/// Temporary file, fsync, rename, directory fsync.
fn write_atomic(dir: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    let stage = dir.join(format!(".{name}.tmp-{}", std::process::id()));
    let result = (|| -> Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&stage)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&stage, dir.join(name))?;
        fs::File::open(dir)?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&stage);
    }
    result.with_context(|| format!("write {}", dir.join(name).display()))
}

/// The prefix of a run directory's name while it is created (#1239).
const STAGE_PREFIX: &str = ".stage-";

/// `.stage-<pid>-<startTime>-<runId>`: the owner's identity, then the run ID.
fn stage_name(owner: &DaemonIdentity, run_id: &str) -> String {
    format!("{STAGE_PREFIX}{}-{}-{run_id}", owner.pid, owner.start_time)
}

/// The owner a staging name records, or `None` when `name` is not a staging name.
fn stage_owner(name: &str) -> Option<DaemonIdentity> {
    let mut parts = name.strip_prefix(STAGE_PREFIX)?.splitn(3, '-');
    let pid = parts.next()?.parse().ok()?;
    let start_time = parts.next()?.parse().ok()?;
    generation_id(parts.next()?).ok()?;
    Some(DaemonIdentity { pid, start_time })
}

fn corrupt(what: &str) -> anyhow::Error {
    anyhow::anyhow!("{PRODUCER_STATE_CORRUPT}: {what}")
}

/// What a resident server directory's `server.json` read found (#1420).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ResidentRecord {
    /// No `server.json`: the directory was created and nothing else happened.
    Absent,
    /// It exists but cannot be read: an I/O error, a symlink or not a regular file, or over
    /// 64 KiB. Nothing about the server can be proven from it.
    Unreadable,
    Present(Vec<u8>),
}

/// A resident server directory: `(producer, serverId, server.json)` (#1420).
pub type ResidentDir = (String, String, ResidentRecord);

/// Where one checkout's producer state lives, as paths only (#1420): it holds no workspace
/// identity, root handle or other descriptor, so a long-lived owner that keeps it keeps none
/// of the checkout's files open. Taken from an identity whose root overlap was already checked.
#[derive(Clone, Debug)]
pub struct StateLocation {
    cache: PathBuf,
    path: PathBuf,
}

impl StateLocation {
    pub fn new(roots: &TopologyRoots, identity: &WorkspaceIdentity) -> Self {
        Self {
            cache: roots.cache.clone(),
            path: roots.producer_state_dir(identity),
        }
    }

    /// `StateDir::open` at this location.
    pub fn open(&self) -> Result<StateDir> {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.cache)?;
        ensure_private(&self.cache.join("producers"))?;
        ensure_private(&self.path)?;
        Ok(StateDir {
            path: self.path.clone(),
        })
    }

    /// `StateDir::existing` at this location.
    pub fn existing(&self) -> Result<Option<StateDir>> {
        if fs::symlink_metadata(&self.path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        {
            return Ok(None);
        }
        check_private(&self.cache.join("producers"))?;
        check_private(&self.path)?;
        Ok(Some(StateDir {
            path: self.path.clone(),
        }))
    }
}

/// The producer state directory of one checkout.
#[derive(Clone, Debug)]
pub struct StateDir {
    path: PathBuf,
}

impl StateDir {
    /// Create the state directory lazily, 0700 at every level below the cache.
    pub fn open(roots: &TopologyRoots, identity: &WorkspaceIdentity) -> Result<Self> {
        roots.reject_root_overlap(identity)?;
        let path = roots.producer_state_dir(identity);
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&roots.cache)?;
        ensure_private(&roots.cache.join("producers"))?;
        ensure_private(&path)?;
        Ok(Self { path })
    }

    /// The state directory when it exists and is safe; absent is `None`.
    pub fn existing(roots: &TopologyRoots, identity: &WorkspaceIdentity) -> Result<Option<Self>> {
        let path = roots.producer_state_dir(identity);
        if fs::symlink_metadata(&path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
            return Ok(None);
        }
        check_private(&roots.cache.join("producers"))?;
        check_private(&path)?;
        Ok(Some(Self { path }))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// A SQLite leaf in the private state directory, absent or a private regular file.
    pub(crate) fn sqlite_path(&self, name: &str) -> Result<PathBuf> {
        let path = self.path.join(name);
        match fs::symlink_metadata(&path) {
            Ok(meta) => ensure!(
                meta.is_file()
                    && !meta.file_type().is_symlink()
                    && meta.uid() == unsafe { libc::geteuid() }
                    && meta.mode() & 0o077 == 0,
                "{UNSAFE_STATE}"
            ),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        Ok(path)
    }

    pub fn run_dir(&self, run_id: &str) -> Result<PathBuf> {
        Ok(self.path.join("runs").join(generation_id(run_id)?))
    }

    pub fn pickup_dir(&self, generation: &str) -> Result<PathBuf> {
        Ok(self.path.join("pickups").join(generation_id(generation)?))
    }

    /// A bare run directory with no record, for building fixture state. A run is created
    /// with its record by `create_run`.
    pub fn create_run_dir(&self, run_id: &str) -> Result<PathBuf> {
        let dir = self.run_dir(run_id)?;
        check_private(&self.path)?;
        ensure_private(&self.path.join("runs"))?;
        ensure_private(&dir)?;
        Ok(dir)
    }

    /// Create a run's directory with its first record (#1239). The directory is built under
    /// a staging name carrying the owner's identity (`record.daemon`) and renamed into place
    /// once `run.json` is written, so `runs/<runId>/` never exists without a record and a
    /// sweep cannot take a live run for a crash leftover. A staging directory the owner
    /// leaves by crashing is another daemon's at the next sweep, which removes it.
    pub fn create_run(&self, record: &RunRecord) -> Result<PathBuf> {
        self.create_run_with_hook(record, || {})
    }

    /// `create_run`, calling `before_record` once the staging directory exists and before
    /// the record is written into it.
    pub(crate) fn create_run_with_hook(
        &self,
        record: &RunRecord,
        before_record: impl FnOnce(),
    ) -> Result<PathBuf> {
        let dir = self.run_dir(&record.run_id)?;
        check_private(&self.path)?;
        let runs = self.path.join("runs");
        ensure_private(&runs)?;
        let stage = runs.join(stage_name(&record.daemon, &record.run_id));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&stage)
            .with_context(|| format!("create {}", stage.display()))?;
        let result = (|| -> Result<()> {
            before_record();
            write_atomic(&stage, "run.json", &serde_json::to_vec(record)?)?;
            fs::rename(&stage, &dir)
                .with_context(|| format!("rename {} to {}", stage.display(), dir.display()))?;
            fs::File::open(&runs)
                .and_then(|runs| runs.sync_all())
                .with_context(|| format!("sync {}", runs.display()))
        })();
        if result.is_err() {
            // Nothing else names a fresh run ID: neither directory is anyone else's.
            let _ = remove_tree(&stage);
            let _ = remove_tree(&dir);
        }
        result.map(|()| dir)
    }

    pub fn create_pickup_dir(&self, generation: &str) -> Result<PathBuf> {
        let dir = self.pickup_dir(generation)?;
        check_private(&self.path)?;
        ensure_private(&self.path.join("pickups"))?;
        ensure_private(&dir)?;
        Ok(dir)
    }

    /// `approvals/<producer>.json`. The name becomes a file name, so it is a bounded slug.
    pub fn approval_path(&self, producer: &str) -> Result<PathBuf> {
        ensure!(
            (1..=64).contains(&producer.len())
                && producer
                    .bytes()
                    .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-')),
            "invalid_request: producer name"
        );
        Ok(self.path.join("approvals").join(format!("{producer}.json")))
    }

    /// The approval record's bytes; `None` when there is no `approvals/` directory or record.
    /// A record over 64 KiB is an error.
    pub fn read_approval_bytes(&self, producer: &str) -> Result<Option<Vec<u8>>> {
        use std::io::Read;
        let path = self.approval_path(producer)?;
        check_private(&self.path)?;
        let dir = self.path.join("approvals");
        match fs::symlink_metadata(&dir) {
            Ok(_) => check_private(&dir)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).with_context(|| format!("inspect {}", dir.display())),
        }
        let file = match fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&path)
        {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).with_context(|| format!("read {}", path.display())),
        };
        let mut bytes = Vec::new();
        file.take(MAX_APPROVAL_BYTES + 1)
            .read_to_end(&mut bytes)
            .with_context(|| format!("read {}", path.display()))?;
        ensure!(
            bytes.len() as u64 <= MAX_APPROVAL_BYTES,
            corrupt("approval record")
        );
        Ok(Some(bytes))
    }

    /// Replace the approval record atomically, creating `approvals/` at 0700.
    pub fn write_approval_bytes(&self, producer: &str, bytes: &[u8]) -> Result<()> {
        self.approval_path(producer)?;
        check_private(&self.path)?;
        let dir = self.path.join("approvals");
        ensure_private(&dir)?;
        write_atomic(&dir, &format!("{producer}.json"), bytes)
    }

    pub fn write_run_record(&self, record: &RunRecord) -> Result<()> {
        let dir = self.run_dir(&record.run_id)?;
        write_atomic(&dir, "run.json", &serde_json::to_vec(record)?)
    }

    /// `None` when the run has no record; a record that fails its closed
    /// parse is `producer_state_corrupt`.
    pub fn read_run_record(&self, run_id: &str) -> Result<Option<RunRecord>> {
        let path = self.run_dir(run_id)?.join("run.json");
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).with_context(|| format!("read {}", path.display())),
        };
        let record: RunRecord =
            serde_json::from_slice(&bytes).map_err(|_| corrupt("run record"))?;
        ensure!(record.run_id == run_id, corrupt("run record identity"));
        Ok(Some(record))
    }

    /// Every run directory with its record, or the error that made the
    /// record unreadable.
    fn scan_runs(&self) -> Result<Vec<(String, Result<Option<RunRecord>>)>> {
        let runs = self.path.join("runs");
        let entries = match fs::read_dir(&runs) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e).with_context(|| format!("list {}", runs.display())),
        };
        let mut out = Vec::new();
        for entry in entries {
            let Ok(name) = entry?.file_name().into_string() else {
                continue;
            };
            if generation_id(&name).is_err() {
                continue;
            }
            let record = self.read_run_record(&name);
            out.push((name, record));
        }
        Ok(out)
    }

    /// Every run record, or `None` when any record could not be read (#664): an incomplete
    /// history cannot show that a producer never ran.
    pub fn complete_runs(&self) -> Result<Option<Vec<RunRecord>>> {
        let mut records = Vec::new();
        for (_, record) in self.scan_runs()? {
            match record {
                Ok(Some(record)) => records.push(record),
                Ok(None) => {}
                Err(_) => return Ok(None),
            }
        }
        Ok(Some(records))
    }

    /// Readable run records, newest first. Corrupt records are ignored.
    pub fn runs(&self) -> Result<Vec<RunRecord>> {
        let mut records: Vec<RunRecord> = self
            .scan_runs()?
            .into_iter()
            .filter_map(|(_, record)| record.ok().flatten())
            .collect();
        records.sort_by(|a, b| (b.created_at, &b.run_id).cmp(&(a.created_at, &a.run_id)));
        Ok(records)
    }

    /// The producer phase ended: remove what only the producer needed. The log
    /// tails are already in `run.json`.
    pub fn end_producer_phase(&self, run_id: &str) -> Result<()> {
        let dir = self.run_dir(run_id)?;
        PHASE_DIRS
            .iter()
            .try_for_each(|name| remove_tree(&dir.join(name)))
    }

    /// The import request is terminal. Keep the SQL-published last successful
    /// run's inputs in place; other generations retain only `run.json`.
    pub fn strip_to_record(&self, run_id: &str) -> Result<()> {
        self.end_producer_phase(run_id)?;
        let dir = self.run_dir(run_id)?;
        if super::producer_retention::held_dirs(self)?.contains(&dir) {
            return Ok(());
        }
        IMPORT_DIRS
            .iter()
            .try_for_each(|name| remove_tree(&dir.join(name)))
    }

    /// Keep `run.json` for the newest terminal runs and delete the rest. A run directory in
    /// `keep` (named by a queued or running generated import) is neither deleted nor counted:
    /// its inputs live until the request is terminal (T09).
    pub fn prune_runs(&self, keep: &BTreeSet<PathBuf>) -> Result<()> {
        let mut keep = keep.clone();
        keep.extend(super::producer_retention::held_dirs(self)?);
        let mut terminal = Vec::new();
        for record in self.runs()? {
            if record.state.is_terminal() && !kept(&keep, &self.run_dir(&record.run_id)?) {
                // Reclaim superseded inputs at the terminal owner's cleanup, not
                // only when record-count retention eventually removes this run.
                self.strip_to_record(&record.run_id)?;
                terminal.push(record);
            }
        }
        for old in terminal.split_off(terminal.len().min(RETAINED_RUNS)) {
            remove_tree(&self.run_dir(&old.run_id)?)?;
        }
        Ok(())
    }

    pub fn remove_pickup_dir(&self, generation: &str) -> Result<()> {
        remove_tree(&self.pickup_dir(generation)?)
    }

    pub fn read_pickup_config(&self) -> Result<Option<PickupConfig>> {
        match fs::read(self.path.join("pickup.json")) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map(Some)
                .map_err(|_| corrupt("pickup configuration")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).context("read pickup.json"),
        }
    }

    pub fn write_pickup_config(&self, config: &PickupConfig) -> Result<()> {
        check_private(&self.path)?;
        write_atomic(&self.path, "pickup.json", &serde_json::to_vec(config)?)
    }

    pub fn clear_pickup_config(&self) -> Result<()> {
        remove_tree(&self.path.join("pickup.json"))
    }

    /// `resident/<producer>/<serverId>/`: one resident server's private directory (#1420).
    pub fn resident_dir(&self, producer: &str, server_id: &str) -> Result<PathBuf> {
        self.approval_path(producer)?;
        Ok(self
            .path
            .join("resident")
            .join(producer)
            .join(generation_id(server_id)?))
    }

    /// Create a resident server's directory, 0700 at every level. A level that exists but is
    /// not a private directory (a symlink included) is refused, never repaired (T02).
    pub fn create_resident_dir(&self, producer: &str, server_id: &str) -> Result<PathBuf> {
        let dir = self.resident_dir(producer, server_id)?;
        check_private(&self.path)?;
        ensure_private(&self.path.join("resident"))?;
        ensure_private(&self.path.join("resident").join(producer))?;
        ensure_private(&dir)?;
        Ok(dir)
    }

    /// Check every level from the state directory down to `producer`'s resident directory, in
    /// order, so nothing below an unsafe level is looked at. `false` when a level is missing.
    fn resident_levels(&self, producer: &str) -> Result<bool> {
        check_private(&self.path)?;
        Ok(existing_private(&self.path.join("resident"))?
            && existing_private(&self.path.join("resident").join(producer))?)
    }

    /// Replace a resident server's `server.json` atomically. Every level down to the server's
    /// directory must be an existing private directory.
    pub fn write_resident_record(
        &self,
        producer: &str,
        server_id: &str,
        bytes: &[u8],
    ) -> Result<()> {
        let dir = self.resident_dir(producer, server_id)?;
        ensure!(self.resident_levels(producer)?, "{UNSAFE_STATE}");
        check_private(&dir)?;
        write_atomic(&dir, "server.json", bytes)
    }

    /// Remove a resident server's directory. A missing level means nothing to remove; an unsafe
    /// one is refused and nothing below it is touched.
    pub fn remove_resident_dir(&self, producer: &str, server_id: &str) -> Result<()> {
        let dir = self.resident_dir(producer, server_id)?;
        if !self.resident_levels(producer)? || !existing_private(&dir)? {
            return Ok(());
        }
        remove_tree(&dir)
    }

    /// Every resident server directory, as `(producer, serverId, server.json)`. A missing
    /// record is `Absent`; one that cannot be read, is not a regular file or is over 64 KiB is
    /// `Unreadable`. An entry whose name is not a producer slug or a server ID is skipped and
    /// never looked into. Any level that is not a private directory (a symlink included)
    /// refuses the whole listing with `unsafe producer state`, before anything below it is
    /// read (T02).
    pub fn resident_dirs(&self) -> Result<Vec<ResidentDir>> {
        use std::io::Read;
        let mut found = Vec::new();
        check_private(&self.path)?;
        let resident = self.path.join("resident");
        if !existing_private(&resident)? {
            return Ok(found);
        }
        for producer in fs::read_dir(&resident)? {
            let producer = producer?;
            let Some(name) = producer.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if self.approval_path(&name).is_err() {
                continue;
            }
            check_private(&producer.path())?;
            for server in fs::read_dir(producer.path())? {
                let server = server?;
                let Some(id) = server.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                if self.resident_dir(&name, &id).is_err() {
                    continue;
                }
                check_private(&server.path())?;
                let path = server.path().join("server.json");
                let record = match fs::symlink_metadata(&path) {
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => ResidentRecord::Absent,
                    Ok(meta) if meta.is_file() => fs::OpenOptions::new()
                        .read(true)
                        .custom_flags(libc::O_NOFOLLOW)
                        .open(&path)
                        .ok()
                        .and_then(|file| {
                            let mut bytes = Vec::new();
                            file.take(MAX_APPROVAL_BYTES + 1)
                                .read_to_end(&mut bytes)
                                .ok()?;
                            (bytes.len() as u64 <= MAX_APPROVAL_BYTES).then_some(bytes)
                        })
                        .map_or(ResidentRecord::Unreadable, ResidentRecord::Present),
                    _ => ResidentRecord::Unreadable,
                };
                found.push((name.clone(), id, record));
            }
        }
        found.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
        Ok(found)
    }

    /// Recover from a crashed daemon. `keep` holds the generation directories
    /// named by queued or running generated import requests.
    ///
    /// A non-terminal run owned by another daemon is stripped and then marked
    /// `failed/abandoned`. Its recorded group is never signalled: with only a PID
    /// and start time, a replacement daemon cannot atomically prove it still owns
    /// the group (owner ruling 2026-11-02, #624). A group that no longer exists is
    /// recorded `empty`; otherwise termination is unestablished and the group
    /// status `unknown`, and an orphaned producer may run to completion. A run directory
    /// whose record fails its closed parse is removed; one that cannot be read
    /// for another reason is left and reported. A pickup
    /// directory that no request names is removed. The inputs an abandoned run
    /// kept are stripped by the first sweep after its request settles.
    pub fn sweep(
        &self,
        this_daemon: &DaemonIdentity,
        keep: &BTreeSet<PathBuf>,
    ) -> Result<SweepReport> {
        let mut keep = keep.clone();
        keep.extend(super::producer_retention::held_dirs(self)?);
        let kept = |dir: &Path| kept(&keep, dir);
        let mut report = SweepReport::default();
        // A run directory still under its staging name (#1239). This daemon's is a live run
        // about to publish its first record; another daemon's is a crash leftover, as a
        // non-terminal record of another daemon is.
        if let Ok(entries) = fs::read_dir(self.path.join("runs")) {
            for entry in entries {
                let entry = entry?;
                let owner = entry.file_name().to_str().and_then(stage_owner);
                if owner.is_some_and(|owner| owner != *this_daemon) {
                    remove_tree(&entry.path())?;
                }
            }
        }
        for (run_id, record) in self.scan_runs()? {
            let dir = self.run_dir(&run_id)?;
            let mut record = match record {
                Ok(Some(record)) => record,
                // No record, or one that fails its closed parse, names no
                // group; the directory goes.
                Ok(None) => {
                    if !kept(&dir) {
                        remove_tree(&dir)?;
                    }
                    continue;
                }
                Err(e) if e.to_string().starts_with(PRODUCER_STATE_CORRUPT) => {
                    if !kept(&dir) {
                        remove_tree(&dir)?;
                    }
                    continue;
                }
                // An I/O fault says nothing about the record: leave it and report.
                Err(_) => {
                    report.unreadable_runs.push(run_id);
                    continue;
                }
            };
            if record.state.is_terminal() {
                // Reclaim superseded successful inputs as well as abandoned requests.
                // The current successful hold and queued/running requests stay intact.
                if !kept(&dir) {
                    self.strip_to_record(&run_id)?;
                }
                continue;
            }
            if record.daemon == *this_daemon {
                continue;
            }
            // A run whose producer phase ended keeps what its owner established. Otherwise a
            // probe, which signals nothing, decides: no process in the recorded group ID means
            // the run's group is gone; any other answer may be the run's group or a reuse of
            // its ID, so membership is unknown.
            if record.group_status.is_none()
                && let Some(process) = record.process
            {
                record.group_status = Some(if process_info::group_exists(process.pgid) {
                    GroupStatus::Unknown
                } else {
                    GroupStatus::Empty
                });
            }
            let unestablished = matches!(
                record.group_status,
                Some(GroupStatus::Unknown | GroupStatus::Survived)
            );
            if unestablished && let Some(process) = record.process {
                report.unestablished_groups.push(process.pgid);
            }
            // Strip first, then publish the terminal record, so a terminal record means the
            // sweep is done with the directory. A crash between the two leaves a stripped
            // directory under a non-terminal record, which the next sweep abandons again.
            if kept(&dir) {
                self.end_producer_phase(&run_id)?;
            } else {
                self.strip_to_record(&run_id)?;
            }
            record.state = RunState::Failed;
            record.outcome = Some("abandoned".to_owned());
            record.error_code = Some(if unestablished {
                "abandoned: producer termination unestablished".to_owned()
            } else {
                "abandoned".to_owned()
            });
            record.finished_at = Some(now_millis());
            self.write_run_record(&record)?;
            report.abandoned_runs.push(run_id);
        }
        self.prune_runs(&keep)?;
        let pickups = self.path.join("pickups");
        if let Ok(entries) = fs::read_dir(&pickups) {
            for entry in entries {
                let entry = entry?;
                if !kept(&entry.path()) {
                    remove_tree(&entry.path())?;
                    report
                        .removed_pickups
                        .push(entry.file_name().to_string_lossy().into_owned());
                }
            }
        }
        Ok(report)
    }
}

/// Whether `dir`, spelled as given or canonicalized, is in `keep`.
fn kept(keep: &BTreeSet<PathBuf>, dir: &Path) -> bool {
    keep.contains(dir) || fs::canonicalize(dir).is_ok_and(|real| keep.contains(&real))
}
