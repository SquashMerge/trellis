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
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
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
/// The kept build-data target directories, one per producer (#1414).
const BUILD_DATA: &str = "build-data";
/// The largest build-data target directory a run keeps for the next run (#1414).
pub const BUILD_DATA_MAX_BYTES: u64 = 4 << 30;

/// Whether a run's build-data target directory was kept for the next run, and if not, why.
/// The file whose presence makes a kept build-data directory reusable (#1414).
const KEPT_MARKER: &str = ".trellis-kept";

/// A sync of the build-data protocol, where a test can inject a fault.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BuildDataStep {
    /// The take's sync of the kept marker's removal, before the move.
    TakeSync,
    /// The stage's sync of the removal of a marker the producer wrote, before anything else.
    StageSync,
    /// The commit's sync of the kept marker.
    KeepSync,
}

/// Called before each build-data sync; an error fails that sync.
pub type BuildDataFault<'a> = &'a dyn Fn(BuildDataStep) -> std::io::Result<()>;

/// No injected faults.
pub fn no_build_data_fault(_: BuildDataStep) -> std::io::Result<()> {
    Ok(())
}

/// What `stage_build_data` did with a run's target directory.
pub enum BuildDataStage {
    Staged(StagedBuildData),
    /// The run left no target directory, or one that is not a plain directory.
    Absent,
    TooLarge,
}

/// A run's target directory under its kept name, not yet marked reusable. `commit` marks it;
/// dropped uncommitted, or after a failed commit, it is discarded, so no exit leaves a
/// reusable directory the run did not commit (#1414).
#[must_use]
pub struct StagedBuildData {
    slot: Option<PathBuf>,
}

impl StagedBuildData {
    /// Write the kept marker and sync it. On an error the marker is removed again and the
    /// directory is discarded when this is dropped.
    pub fn commit(&mut self, fault: BuildDataFault<'_>) -> Result<()> {
        let Some(slot) = &self.slot else {
            return Ok(());
        };
        let marker = slot.join(KEPT_MARKER);
        let result = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&marker)
            .with_context(|| format!("create {}", marker.display()))
            .and_then(|_| sync_dir(slot, BuildDataStep::KeepSync, fault));
        match result {
            Ok(()) => {
                self.slot = None;
                Ok(())
            }
            Err(error) => {
                let _ = fs::remove_file(&marker);
                Err(error)
            }
        }
    }
}

impl Drop for StagedBuildData {
    fn drop(&mut self) {
        if let Some(slot) = self.slot.take() {
            let _ = discard_slot(&slot);
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BuildDataKept {
    Kept,
    /// The run left no target directory, or one that is not a plain directory.
    Absent,
    TooLarge,
}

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
    /// How an automatic run used its resident server (#1417): `resident: delta`,
    /// `resident: full (<reason>)`, or why it fell back to the batch command, such as
    /// `resident: backoff`. `None` when the run never tried one.
    #[serde(default)]
    pub resident: Option<String>,
    /// The documents of an imported TypeScript run among the checkout's JavaScript and
    /// TypeScript sources, with a low-coverage warning (#1511). `None` for other runs.
    #[serde(default)]
    pub coverage: Option<crate::producer_records::Coverage>,
    /// Bounded planning/driver results, not import coverage or an automatic scheduling signal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_projects: Option<crate::producer_records::PackageProjectsSummary>,
    /// The scip-java documents under build output directories the run's batch dropped before
    /// admission (#1510). `None` when nothing was dropped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_output_omitted: Option<crate::producer_records::BuildOutputOmission>,
    /// The packages whose build script a resident rust-analyzer use's server ran without
    /// recording its output (#1651): the script failed, for example on a file its worktree
    /// does not hold, so the server counts every file of the package as a build input and an
    /// edit there restarts it. `None` when every build script recorded its output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_scripts_without_output: Option<Vec<String>>,
    /// `incomplete` when the scan behind `build_scripts_without_output` could not finish: a
    /// directory could not be read, or the scan met its bounds (#1651). The note is then
    /// withheld rather than read as "every build script recorded its output".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_scripts_scan: Option<String>,
    /// How the run treated its revision's nested Cargo workspace roots (#1636). `None` for a
    /// producer that has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nested_roots: Option<crate::producer_records::NestedRoots>,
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

    /// `build-data/<producer>-<key>`: a producer's kept target directory, named by the key of
    /// everything that changes its build outputs (#1414).
    fn build_data_slot(&self, producer: &str, key: &str) -> Result<PathBuf> {
        self.approval_path(producer)?;
        ensure!(build_data_key(key), "invalid_request: build data key");
        Ok(self.path.join(BUILD_DATA).join(format!("{producer}-{key}")))
    }

    /// The entries of `build-data/` that hold `producer`'s target directories, under any key.
    fn build_data_entries(&self, producer: &str) -> Result<Vec<PathBuf>> {
        let dir = self.path.join(BUILD_DATA);
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e).with_context(|| format!("list {}", dir.display())),
        };
        let mut out = Vec::new();
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            let Some(key) = name
                .to_str()
                .and_then(|name| name.strip_prefix(producer))
                .and_then(|rest| rest.strip_prefix('-'))
            else {
                continue;
            };
            if build_data_key(key) {
                out.push(entry.path());
            }
        }
        Ok(out)
    }

    /// The safe entries of `producer` in `build-data/`, or `None` when there is no
    /// `build-data/`. Every entry is checked before anything is changed: an unsafe one is
    /// refused, never repaired or removed.
    fn safe_build_data_entries(
        &self,
        producer: &str,
        create: bool,
    ) -> Result<Option<Vec<PathBuf>>> {
        check_private(&self.path)?;
        let dir = self.path.join(BUILD_DATA);
        if create {
            ensure_private(&dir)?;
        } else {
            match fs::symlink_metadata(&dir) {
                Ok(_) => check_private(&dir)?,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(e).with_context(|| format!("inspect {}", dir.display())),
            }
        }
        let entries = self.build_data_entries(producer)?;
        entries.iter().try_for_each(|entry| check_private(entry))?;
        Ok(Some(entries))
    }

    /// Move `producer`'s kept target directory for `key` to `into` (the run's `target/`,
    /// which must not exist yet) and discard any kept under another key. True when one was
    /// moved; otherwise, and on any error, `into` was not created and the run starts cold.
    ///
    /// A directory is reusable only while it holds its kept marker. The marker's removal is
    /// made durable before the move, so whatever the move leaves behind after a crash or a
    /// power loss is never reusable: the producer never writes into a directory that could
    /// reappear under its kept name with the marker (#1414).
    pub fn take_build_data(
        &self,
        producer: &str,
        key: &str,
        into: &Path,
        fault: BuildDataFault<'_>,
    ) -> Result<bool> {
        let slot = self.build_data_slot(producer, key)?;
        let Some(entries) = self.safe_build_data_entries(producer, false)? else {
            return Ok(false);
        };
        for entry in entries.iter().filter(|entry| **entry != slot) {
            discard_slot(entry)?;
        }
        if !entries.contains(&slot) {
            return Ok(false);
        }
        let marker = slot.join(KEPT_MARKER);
        if !fs::symlink_metadata(&marker).is_ok_and(|meta| meta.is_file()) {
            discard_slot(&slot)?;
            return Ok(false);
        }
        fs::remove_file(&marker).with_context(|| format!("remove {}", marker.display()))?;
        // An unsynced removal could be undone by a power loss: then the directory stays where
        // it is, unmarked for this daemon, and the next take discards it.
        sync_dir(&slot, BuildDataStep::TakeSync, fault)?;
        fs::rename(&slot, into)
            .with_context(|| format!("rename {} to {}", slot.display(), into.display()))?;
        Ok(true)
    }

    /// Move the run's target directory `from` to `producer`'s kept name for `key`, replacing
    /// any kept before, without its marker: it is not reusable until the returned stage
    /// commits. The caller stages only the directory of a producer that exited 0 with its
    /// group proven empty; anything else is in doubt and is removed with the run's phase
    /// directories. One larger than `max_bytes` is not staged either.
    pub fn stage_build_data(
        &self,
        producer: &str,
        key: &str,
        from: &Path,
        max_bytes: u64,
        fault: BuildDataFault<'_>,
    ) -> Result<BuildDataStage> {
        let slot = self.build_data_slot(producer, key)?;
        match fs::symlink_metadata(from) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Ok(BuildDataStage::Absent),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(BuildDataStage::Absent);
            }
            Err(e) => return Err(e).with_context(|| format!("inspect {}", from.display())),
        }
        // A marker the producer wrote itself must never make the directory reusable: its
        // removal is durable before the walk could make the marker durable, and before the
        // rename. If the removal cannot be synced, nothing is staged.
        remove_tree(&from.join(KEPT_MARKER))?;
        sync_dir(from, BuildDataStep::StageSync, fault)?;
        if !sync_within_bytes(from, max_bytes)? {
            return Ok(BuildDataStage::TooLarge);
        }
        // A barrier: the contents reach stable storage before the marker can (a full device
        // flush on macOS, where `fsync` alone stops at the drive's cache).
        fs::File::open(from)
            .and_then(|dir| dir.sync_all())
            .with_context(|| format!("sync {}", from.display()))?;
        let entries = self
            .safe_build_data_entries(producer, true)?
            .unwrap_or_default();
        entries.iter().try_for_each(|entry| discard_slot(entry))?;
        // The producer created it; as a level of producer state it is private.
        fs::set_permissions(from, fs::Permissions::from_mode(0o700))
            .with_context(|| format!("chmod {}", from.display()))?;
        fs::rename(from, &slot)
            .with_context(|| format!("rename {} to {}", from.display(), slot.display()))?;
        Ok(BuildDataStage::Staged(StagedBuildData { slot: Some(slot) }))
    }

    /// `stage_build_data`, then commit at once.
    pub fn keep_build_data(
        &self,
        producer: &str,
        key: &str,
        from: &Path,
        max_bytes: u64,
        fault: BuildDataFault<'_>,
    ) -> Result<BuildDataKept> {
        match self.stage_build_data(producer, key, from, max_bytes, fault)? {
            BuildDataStage::Staged(mut staged) => {
                staged.commit(fault)?;
                Ok(BuildDataKept::Kept)
            }
            BuildDataStage::Absent => Ok(BuildDataKept::Absent),
            BuildDataStage::TooLarge => Ok(BuildDataKept::TooLarge),
        }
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

/// Sync directory `dir`, after giving `fault` the chance to fail `step`.
fn sync_dir(dir: &Path, step: BuildDataStep, fault: BuildDataFault<'_>) -> Result<()> {
    fault(step)
        .and_then(|()| fs::File::open(dir)?.sync_all())
        .with_context(|| format!("sync {}", dir.display()))
}

/// Discard a kept build-data directory: remove its marker, make that durable, and only then
/// remove the rest, so a power loss can never bring the marker back over partial contents.
/// When the removal cannot be made durable the directory is left, unmarked, for a later take.
fn discard_slot(slot: &Path) -> Result<()> {
    match fs::remove_file(slot.join(KEPT_MARKER)) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(|| format!("remove {}", slot.display())),
    }
    fs::File::open(slot)
        .and_then(|dir| dir.sync_all())
        .with_context(|| format!("sync {}", slot.display()))?;
    remove_tree(slot)
}

/// A build-data key: 64 lowercase hex digits.
fn build_data_key(key: &str) -> bool {
    key.len() == 64 && key.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Whether the regular files under `dir` total at most `max_bytes`, writing every regular
/// file and directory under it to stable storage on the way (#1414): a kept directory's
/// contents must be durable before its marker is, or a power loss could leave torn build data
/// under a durable marker. Each is `fsync`ed; the caller's `sync_all` (a full flush on macOS)
/// then flushes the device before the marker is written. Symbolic links are neither followed nor synced; the walk
/// stops as soon as the total exceeds the bound.
fn sync_within_bytes(dir: &Path, max_bytes: u64) -> Result<bool> {
    fn fsync(path: &Path) -> Result<()> {
        let file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)
            .with_context(|| format!("open {}", path.display()))?;
        // `File::sync_all` is a full device flush on macOS; one per file would cost seconds.
        if unsafe { libc::fsync(std::os::fd::AsRawFd::as_raw_fd(&file)) } != 0 {
            return Err(std::io::Error::last_os_error())
                .with_context(|| format!("sync {}", path.display()));
        }
        Ok(())
    }
    let mut total = 0_u64;
    let mut pending = vec![dir.to_owned()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).with_context(|| format!("list {}", dir.display()))? {
            let entry = entry?;
            let meta = entry.metadata()?;
            if meta.is_dir() {
                pending.push(entry.path());
            } else if meta.is_file() {
                total = total.saturating_add(meta.len());
                if total > max_bytes {
                    return Ok(false);
                }
                fsync(&entry.path())?;
            }
        }
        fsync(&dir)?;
    }
    Ok(true)
}

/// Whether `dir`, spelled as given or canonicalized, is in `keep`.
fn kept(keep: &BTreeSet<PathBuf>, dir: &Path) -> bool {
    keep.contains(dir) || fs::canonicalize(dir).is_ok_and(|real| keep.contains(&real))
}
