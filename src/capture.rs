//! Immutable admission of filesystem inputs for one indexing pass.
pub use crate::capture_records::{
    CaptureInputObservation, CaptureStat, ROOT_CONFIG_INPUTS, ROOT_TOOLCHAIN_INPUTS,
    SourceOperations, is_root_input, is_root_toolchain_input, root_inputs,
};
pub(crate) use crate::capture_records::{
    EXTRACTOR_INPUT_KEY, MAX_PROJECT_CONFIG_INPUTS, NESTED_CONFIG_INPUTS, SCRIPT_EXTENSIONS,
    is_project_config_name, language_of_path,
};
use crate::{
    indexer::IndexOptions,
    model::{CancelFlag, IndexProgress, SourceFile},
    skipped_source::{self, Skip},
};
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Stamp {
    kind: u8,
    len: u64,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    #[cfg(unix)]
    mtime: (i64, i64),
    #[cfg(unix)]
    ctime: (i64, i64),
}

impl Stamp {
    fn persisted(&self) -> CaptureStat {
        CaptureStat {
            version: 1,
            kind: match self.kind {
                1 => "directory",
                2 => "file",
                _ => "other",
            }
            .into(),
            size: self.len,
            #[cfg(unix)]
            device: Some(self.dev),
            #[cfg(not(unix))]
            device: None,
            #[cfg(unix)]
            inode: Some(self.ino),
            #[cfg(not(unix))]
            inode: None,
            #[cfg(unix)]
            mtime_seconds: Some(self.mtime.0),
            #[cfg(not(unix))]
            mtime_seconds: None,
            #[cfg(unix)]
            mtime_nanoseconds: Some(self.mtime.1),
            #[cfg(not(unix))]
            mtime_nanoseconds: None,
            #[cfg(unix)]
            ctime_seconds: Some(self.ctime.0),
            #[cfg(not(unix))]
            ctime_seconds: None,
            #[cfg(unix)]
            ctime_nanoseconds: Some(self.ctime.1),
            #[cfg(not(unix))]
            ctime_nanoseconds: None,
        }
    }
}

pub(crate) fn stamp(meta: &fs::Metadata) -> Stamp {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    Stamp {
        kind: if meta.is_dir() {
            1
        } else if meta.is_file() {
            2
        } else if meta.is_symlink() {
            4
        } else {
            3
        },
        len: meta.len(),
        #[cfg(unix)]
        dev: meta.dev(),
        #[cfg(unix)]
        ino: meta.ino(),
        #[cfg(unix)]
        mtime: (meta.mtime(), meta.mtime_nsec()),
        #[cfg(unix)]
        ctime: (meta.ctime(), meta.ctime_nsec()),
    }
}
fn check(cancel: &CancelFlag) -> Result<()> {
    ensure!(!cancel.load(Ordering::Relaxed), "indexing cancelled");
    Ok(())
}
fn metadata(path: &Path) -> Result<Option<Stamp>> {
    match fs::symlink_metadata(path) {
        Ok(m) => Ok(Some(stamp(&m))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("input metadata: {}", path.display())),
    }
}
#[cfg(test)]
type SourceReadHook = Box<dyn Fn(&Path, &str)>;
#[cfg(test)]
thread_local! {
    static SOURCE_READ_HOOK: std::cell::RefCell<Option<SourceReadHook>> =
        std::cell::RefCell::new(None);
}
#[cfg(test)]
pub(crate) fn with_source_read_hook<T>(
    hook: impl Fn(&Path, &str) + 'static,
    run: impl FnOnce() -> T,
) -> T {
    SOURCE_READ_HOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            SOURCE_READ_HOOK.with(|slot| *slot.borrow_mut() = None);
        }
    }
    let _reset = Reset;
    run()
}
#[cfg(test)]
fn source_read_hook(path: &Path, phase: &str) {
    SOURCE_READ_HOOK.with(|hook| {
        if let Some(callback) = hook.borrow().as_ref() {
            callback(path, phase);
        }
    });
}

fn open_error(path: &Path, expected: &Stamp, error: std::io::Error) -> Result<Vec<u8>> {
    if metadata(path)?.as_ref() != Some(expected) {
        return Err(SourceInputDrift("input drift during open").into());
    }
    Err(error).with_context(|| format!("opening input: {}", path.display()))
}

fn regular_read(
    path: &Path,
    cap: u64,
    expected: &Stamp,
    cancel: &CancelFlag,
    operations: Option<&mut SourceOperations>,
) -> Result<Vec<u8>> {
    if expected.kind != 2 {
        return Err(unsupported_input(path));
    }
    ensure!(expected.len <= cap, "oversized input: {}", path.display());
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(test)]
    source_read_hook(path, "open");
    let mut file = match options.open(path) {
        Ok(file) => file,
        Err(error) => return open_error(path, expected, error),
    };
    let mut operations = operations;
    if let Some(counts) = operations.as_deref_mut() {
        counts.opens += 1;
    }
    if stamp(&file.metadata()?) != *expected {
        return Err(SourceInputDrift("input drift during open").into());
    }
    let mut bytes = Vec::new();
    let mut buffer = [0u8; 65536];
    loop {
        check(cancel)?;
        let n = match file.read(&mut buffer) {
            Ok(n) => n,
            Err(error) => {
                if metadata(path)?.as_ref() != Some(expected)
                    || stamp(&file.metadata()?) != *expected
                {
                    return Err(SourceInputDrift("input drift during read").into());
                }
                return Err(error).with_context(|| format!("reading input: {}", path.display()));
            }
        };
        if n == 0 {
            break;
        }
        #[cfg(test)]
        source_read_hook(path, "read");
        ensure!(
            (bytes.len() as u64) + (n as u64) <= cap,
            "input exceeded byte limit: {}",
            path.display()
        );
        bytes.extend_from_slice(&buffer[..n]);
    }
    if bytes.len() as u64 != expected.len || stamp(&file.metadata()?) != *expected {
        return Err(SourceInputDrift("input drift during read").into());
    }
    if metadata(path)?.as_ref() != Some(expected) {
        return Err(SourceInputDrift("input replaced during read").into());
    }
    if let Some(counts) = operations {
        counts.complete_reads += 1;
    }
    Ok(bytes)
}
/// The largest executable image a capture admits: it must be a regular file no larger
/// than this. Linux debug test-support binaries outgrew 512 MiB (#1495); the running
/// image is hashed in bounded chunks, so this bounds read time, not memory.
const EXECUTABLE_MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;
fn hash(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}
#[cfg(unix)]
fn identity(item: &Stamp) -> Option<(u64, u64)> {
    Some((item.dev, item.ino))
}
#[cfg(not(unix))]
fn identity(_item: &Stamp) -> Option<(u64, u64)> {
    None
}

/// An input over its cap that is not admitted unread fails the capture as the typed
/// `limit_exceeded: input bytes` (#582), not `index_failed: internal error`. The path stays
/// in the diagnostics chain; the terminal row records only the code and reason.
fn input_over_cap(path: &Path) -> anyhow::Error {
    anyhow::Error::from(crate::store::requests::TypedFailure {
        code: "limit_exceeded",
        detail: "input bytes".to_owned(),
    })
    .context(format!("oversized input: {}", path.display()))
}

fn unsupported_input(path: &Path) -> anyhow::Error {
    anyhow::Error::from(crate::store::requests::TypedFailure {
        code: "index_failed",
        detail: "unsupported input type".to_owned(),
    })
    .context(format!("expected a regular file at {path:?}"))
}

/// Rules contents are read by rules queries, not fingerprinted as a native build input.
/// Still refuse an unsupported rules entry during capture, without reading through it.
fn check_rules_input_type(root: &Path) -> Result<()> {
    let path = root.join(crate::capture_records::RULES_PATH);
    let parent = path.parent().context("missing rules directory")?;
    if let Some(item) = metadata(parent)? {
        if item.kind != 1 {
            return Err(unsupported_input(parent));
        }
        if metadata(&path)?.is_some_and(|item| item.kind != 2) {
            return Err(unsupported_input(&path));
        }
    }
    Ok(())
}

/// Where an input over its cap goes: `None` fails the capture; a config input is instead
/// admitted unread, with the placeholder as its bytes, and recorded here (#581).
type SkippedInputs<'a> = Option<&'a mut BTreeSet<PathBuf>>;

enum NonRegularInput {
    Refuse,
    IgnoreDrift,
}

#[allow(clippy::too_many_arguments)] // The capture's admission maps, threaded through.
fn admit_input(
    path: PathBuf,
    cap: u64,
    skipped: SkippedInputs<'_>,
    non_regular: NonRegularInput,
    cancel: &CancelFlag,
    source_identities: &BTreeSet<(u64, u64)>,
    identities: &mut BTreeMap<(u64, u64), PathBuf>,
    inputs: &mut BTreeMap<PathBuf, Option<Stamp>>,
    input_bytes: &mut BTreeMap<PathBuf, Option<Arc<[u8]>>>,
) -> Result<()> {
    let state = metadata(&path)?;
    let bytes = match &state {
        None => None,
        Some(item) => {
            if item.kind != 2 {
                return Err(match non_regular {
                    NonRegularInput::Refuse => unsupported_input(&path),
                    NonRegularInput::IgnoreDrift => SourceInputDrift("ignore input drift").into(),
                });
            }
            let unread = item.len > cap && skipped.is_some();
            if item.len > cap && !unread {
                return Err(input_over_cap(&path));
            }
            let key = identity(item);
            ensure!(
                !key.is_some_and(|key| source_identities.contains(&key)),
                "input aliases source: {}",
                path.display()
            );
            if unread {
                skipped.unwrap().insert(path.clone());
                Some(Arc::from(crate::skipped_config::PLACEHOLDER))
            } else if let Some(old_path) = key.and_then(|key| identities.get(&key)) {
                #[cfg(test)]
                source_read_hook(old_path, "alias");
                if metadata(old_path)? != inputs[old_path] {
                    return Err(SourceInputDrift("input alias drift").into());
                }
                input_bytes
                    .get(old_path)
                    .cloned()
                    .context("missing admitted input")?
            } else {
                Some(Arc::from(regular_read(&path, cap, item, cancel, None)?))
            }
        }
    };
    if let Some(key) = state.as_ref().and_then(identity) {
        identities.entry(key).or_insert_with(|| path.clone());
    }
    inputs.insert(path.clone(), state);
    input_bytes.insert(path, bytes);
    Ok(())
}
fn admit_running_executable(
    image: &RunningExecutable,
    cancel: &CancelFlag,
    source_identities: &BTreeSet<(u64, u64)>,
    identities: &mut BTreeMap<(u64, u64), PathBuf>,
    inputs: &mut BTreeMap<PathBuf, Option<Stamp>>,
    input_bytes: &mut BTreeMap<PathBuf, Option<Arc<[u8]>>>,
) -> Result<()> {
    check(cancel)?;
    let state = image.initial.clone();
    let key = identity(&state);
    ensure!(
        !key.is_some_and(|key| source_identities.contains(&key)),
        "running executable aliases source"
    );
    // No other role may claim this path or inode: its bytes live only in the
    // process-start digest, not the per-capture input byte map.
    ensure!(
        !inputs.contains_key(&image.path) && !key.is_some_and(|key| identities.contains_key(&key)),
        "running executable aliases another input"
    );
    image.verify_stat()?;
    if let Some(key) = key {
        identities.insert(key, image.path.clone());
    }
    inputs.insert(image.path.clone(), Some(state));
    input_bytes.insert(image.path.clone(), None);
    Ok(())
}

fn source(path: &Path) -> bool {
    language_of_path(path).is_some()
}
/// Directories strictly below `root` that contain a source with one of `extensions`,
/// directly or nested.
fn nested_package_dirs(root: &Path, sources: &[PathBuf], extensions: &[&str]) -> BTreeSet<PathBuf> {
    sources
        .iter()
        .filter(|path| {
            path.extension()
                .and_then(|x| x.to_str())
                .is_some_and(|x| extensions.contains(&x))
        })
        .flat_map(|path| path.ancestors().skip(1))
        .filter(|dir| dir.starts_with(root) && *dir != root)
        .map(Path::to_path_buf)
        .collect()
}
/// Whether a file of this name can be a config input at `path`, relative to the root (#2099).
pub(crate) fn config_input_name(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            is_project_config_name(name)
                || NESTED_CONFIG_INPUTS.iter().any(|(known, _)| *known == name)
                || path.components().count() == 1 && is_root_input(name)
        })
}
/// A nested config input: a [`NESTED_CONFIG_INPUTS`] name strictly below the root.
pub(crate) fn nested_config_input(root: &Path, path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| NESTED_CONFIG_INPUTS.iter().any(|(known, _)| *known == name))
        && path.starts_with(root)
        && path.parent() != Some(root)
}
/// A TypeScript project config input: a `tsconfig.<name>.json` at or below the root (#1511).
pub(crate) fn project_config_input(root: &Path, path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(is_project_config_name)
        && path.starts_with(root)
}
/// The workspace inventory and its sources, the stamps of ignore files left unread,
/// and the `tsconfig.<name>.json` files the walk met (#1511).
type Walked = (
    BTreeMap<PathBuf, Stamp>,
    Vec<PathBuf>,
    BTreeMap<PathBuf, Stamp>,
    Vec<PathBuf>,
);

/// The walk's `.ignore` and `.gitignore` rules (#586). The `ignore` walker reads every ignore
/// file it meets whole, following a symlink, so the walk loads them itself instead:
/// - a regular file within the cap is read through the bounded no-follow reader;
/// - a regular file over the cap is never read, and matches nothing (owner ruling
///   2026-11-07): the directory is still walked under the remaining rules;
/// - a non-regular entry (including a symlink or FIFO) is never opened and also matches
///   nothing (#1607).
///
/// As in the walker, a line that is not a valid glob is dropped, a non-UTF-8 line ends its
/// file, and an unreadable file has no rules; admission reports the read failure. Matching
/// keeps the walker's precedence for these options (`require_git(false)`, no parent, global
/// or Git-info rules): the nearest `.ignore` match, else the nearest `.gitignore` match. A
/// whitelist match overrides hiding.
struct IgnoreRules {
    admission: AdmissionRules,
    cap: u64,
    cancel: CancelFlag,
    unread: BTreeMap<PathBuf, Stamp>,
}

#[derive(Clone, Copy)]
pub(crate) enum CapturePathKind {
    File,
    Folder,
}

#[derive(Clone, Copy)]
enum PathAdmission {
    Ignored,
    Hidden,
    Excluded,
    Folder,
    Source,
    OtherFile,
}

impl PathAdmission {
    fn walked(self) -> bool {
        matches!(self, Self::Folder | Self::Source | Self::OtherFile)
    }
}

/// Which paths the walk goes into and admits.
pub(crate) struct AdmissionRules {
    root: PathBuf,
    /// Per directory, its `.ignore` then its `.gitignore` matcher.
    dirs: HashMap<PathBuf, [ignore::gitignore::Gitignore; 2]>,
}

fn ignore_matcher(dir: &Path, path: &Path, bytes: &[u8]) -> ignore::gitignore::Gitignore {
    use std::io::BufRead;
    let mut builder = ignore::gitignore::GitignoreBuilder::new(dir);
    for (index, line) in std::io::Cursor::new(bytes).lines().enumerate() {
        let Ok(line) = line else { break };
        // Git ignores a leading byte order mark.
        let line = if index == 0 {
            line.trim_start_matches('\u{feff}')
        } else {
            &line
        };
        let _ = builder.add_line(Some(path.to_owned()), line);
    }
    builder
        .build()
        .unwrap_or_else(|_| ignore::gitignore::Gitignore::empty())
}

impl IgnoreRules {
    fn load(&mut self, dir: &Path) {
        if self.admission.dirs.contains_key(dir) {
            return;
        }
        let matchers = [".ignore", ".gitignore"].map(|name| {
            let path = dir.join(name);
            match metadata(&path) {
                Ok(Some(item)) if item.kind != 2 || item.len > self.cap => {
                    self.unread.insert(path, item);
                }
                Ok(Some(item)) => {
                    if let Ok(bytes) = regular_read(&path, self.cap, &item, &self.cancel, None) {
                        return ignore_matcher(dir, &path, &bytes);
                    }
                }
                _ => {}
            }
            ignore::gitignore::Gitignore::empty()
        });
        self.admission.dirs.insert(dir.to_owned(), matchers);
    }

    fn load_parents(&mut self, path: &Path) {
        let parents: Vec<_> = path
            .ancestors()
            .skip(1)
            .take_while(|dir| dir.starts_with(&self.admission.root))
            .map(Path::to_path_buf)
            .collect();
        for dir in &parents {
            self.load(dir);
        }
    }
}

impl AdmissionRules {
    /// Whether the walk would leave out the folder at `path`, relative to the root, once it is in
    /// its parent folder.
    pub(crate) fn leaves_out_folder(&self, path: &Path) -> bool {
        !self
            .decision(&self.root.join(path), CapturePathKind::Folder)
            .walked()
    }

    /// Whether `path` is ignored, and whether a whitelist rule names it.
    fn matched(&self, path: &Path, is_dir: bool) -> (bool, bool) {
        let nearest = |kind: usize| {
            path.ancestors()
                .skip(1)
                .take_while(|dir| dir.starts_with(&self.root))
                .filter_map(|dir| self.dirs.get(dir))
                .map(|matchers| matchers[kind].matched(path, is_dir))
                .find(|found| !found.is_none())
                .unwrap_or(ignore::Match::None)
        };
        let found = nearest(0).or(nearest(1));
        (found.is_ignore(), found.is_whitelist())
    }

    fn decision(&self, path: &Path, kind: CapturePathKind) -> PathAdmission {
        if path == self.root {
            return PathAdmission::Folder;
        }
        let is_dir = matches!(kind, CapturePathKind::Folder);
        let (ignored, whitelisted) = self.matched(path, is_dir);
        if ignored {
            return PathAdmission::Ignored;
        }
        if path
            .file_name()
            .is_some_and(|name| name.as_encoded_bytes().starts_with(b"."))
            && !whitelisted
        {
            return PathAdmission::Hidden;
        }
        if path.strip_prefix(&self.root).is_ok_and(excluded_directory) {
            return PathAdmission::Excluded;
        }
        if is_dir {
            PathAdmission::Folder
        } else if source(path) {
            PathAdmission::Source
        } else {
            PathAdmission::OtherFile
        }
    }
}

/// Capture-owned admission for typed absence probes, using only immutable captured rules.
pub(crate) struct PathQualification {
    admission: AdmissionRules,
    skipped: BTreeSet<PathBuf>,
}

impl PathQualification {
    /// `relative` is normalized and checkout-local. Admission permits a check;
    /// only no-follow checkout metadata can prove the typed path absent.
    pub(crate) fn allows_missing(&self, relative: &str, kind: CapturePathKind) -> bool {
        let path = self.admission.root.join(relative);
        if self.skipped.contains(&path) {
            return false;
        }
        for parent in path
            .ancestors()
            .skip(1)
            .take_while(|parent| *parent != self.admission.root.as_path())
        {
            if self.skipped.contains(parent)
                || !self
                    .admission
                    .decision(parent, CapturePathKind::Folder)
                    .walked()
            {
                return false;
            }
        }
        match self.admission.decision(&path, kind) {
            PathAdmission::Folder | PathAdmission::Source | PathAdmission::OtherFile => true,
            // Trailing-slash resolution probes these as files, despite capture hiding them.
            // Only guarded checkout absence, never their omission from capture, is proof.
            PathAdmission::Hidden if matches!(kind, CapturePathKind::File) => matches!(
                path.file_name().and_then(|name| name.to_str()),
                Some(".ts" | ".tsx" | ".d.ts" | ".js" | ".jsx")
            ),
            _ => false,
        }
    }
}

/// Layout exclusions shared with watcher classification. Ignore-file negations
/// cannot override these; Java source trees may contain directories with build
/// output names. `build/` is not one (#1651, #1653): a project may keep sources there,
/// such as a Cargo build script's `include!` files, so it is captured subject to the
/// ignore rules and the capture bounds, like any other directory. `relative` must be a
/// normal path relative to the checkout.
pub(crate) fn excluded_directory(relative: &Path) -> bool {
    match relative.file_name().and_then(|name| name.to_str()) {
        Some(".git" | "node_modules" | ".venv" | ".trellis") => true,
        Some("target" | "dist") => {
            let parts: Vec<_> = relative.components().collect();
            !parts.windows(3).any(|p| {
                p[0].as_os_str() == "src"
                    && matches!(
                        p[1].as_os_str().to_str(),
                        Some("main" | "test" | "testFixtures")
                    )
                    && p[2].as_os_str() == "java"
            })
        }
        _ => false,
    }
}

/// Walk the workspace, applying in-root ignore rules through [`IgnoreRules`].
fn walk(root: &Path, ignore_cap: u64, cancel: &CancelFlag) -> Result<Walked> {
    let rules = Arc::new(std::sync::Mutex::new(IgnoreRules {
        admission: AdmissionRules {
            root: root.to_owned(),
            dirs: HashMap::new(),
        },
        cap: ignore_cap,
        cancel: cancel.clone(),
        unread: BTreeMap::new(),
    }));
    let filter_rules = rules.clone();
    let mut builder = ignore::WalkBuilder::new(root);
    builder
        .require_git(false)
        .follow_links(false)
        .hidden(false)
        .ignore(false)
        .git_ignore(false)
        .parents(false)
        .git_global(false)
        .git_exclude(false)
        .filter_entry(move |e| {
            if e.depth() == 0 {
                return true;
            }
            let kind = if e.file_type().is_some_and(|kind| kind.is_dir()) {
                CapturePathKind::Folder
            } else {
                CapturePathKind::File
            };
            let mut rules = filter_rules.lock().unwrap();
            rules.load_parents(e.path());
            rules.admission.decision(e.path(), kind).walked()
        });
    let mut inventory = BTreeMap::new();
    let mut sources = Vec::new();
    let mut project_configs = Vec::new();
    for entry in builder.build() {
        check(cancel)?;
        let entry = entry.context("workspace walk failed")?;
        let path = entry.path();
        let kind = entry.file_type().context("missing entry type")?;
        // A symlink is never a source, nor a directory to walk, whatever it points to: a
        // file in or out of the checkout, a directory or nothing. It is skipped like an
        // ignored path and never opened or followed (#1601).
        if kind.is_symlink() {
            continue;
        }
        let admission = rules.lock().unwrap().admission.decision(
            path,
            if kind.is_dir() {
                CapturePathKind::Folder
            } else {
                CapturePathKind::File
            },
        );
        if matches!(admission, PathAdmission::Folder | PathAdmission::Source) {
            #[cfg(test)]
            if !kind.is_dir() {
                source_read_hook(path, "walk");
            }
            let item = metadata(path)?.context("walk entry disappeared")?;
            if kind.is_dir() {
                ensure!(item.kind == 1, "directory changed: {}", path.display());
            } else {
                // A changed entry must be walked again to apply the type policy
                // to a consistent snapshot. In particular a replacement symlink
                // must not enter the inventory as an unread source.
                if item.kind == 4 || item.kind == 1 || (item.kind == 2) != kind.is_file() {
                    return Err(SourceInputDrift("source type drift during walk").into());
                }
                sources.push(path.to_owned());
            }
            inventory.insert(path.to_owned(), item);
        } else if kind.is_file()
            && entry
                .file_name()
                .to_str()
                .is_some_and(is_project_config_name)
        {
            project_configs.push(path.to_owned());
        }
        ensure!(
            sources.len() <= 100_000,
            "workspace exceeds 100000 source files"
        );
    }
    sources.sort();
    // A directory with no admitted entry was never asked about; its ignore files are
    // stat-checked here so an unread one is still reported.
    let mut rules = rules.lock().unwrap();
    for dir in inventory
        .iter()
        .filter(|(_, s)| s.kind == 1)
        .map(|(p, _)| p)
    {
        rules.load(dir);
    }
    let unread = std::mem::take(&mut rules.unread);
    project_configs.sort();
    Ok((inventory, sources, unread, project_configs))
}

/// The languages of the sources an index capture of `root` would admit, by the same
/// walk and ignore rules, reading no source. For `producer doctor` (#880).
pub fn languages_present(root: &Path) -> Result<BTreeSet<&'static str>> {
    let root = fs::canonicalize(root)?;
    let cancel = CancelFlag::default();
    let (_, sources, _, _) = walk(
        &root,
        crate::skipped_config::CONFIG_INPUT_MAX_BYTES,
        &cancel,
    )?;
    Ok(sources
        .iter()
        .filter_map(|path| language_of_path(path))
        .collect())
}

/// The running image must be pinned before the executable pathname is replaced.
/// The CLI calls this at startup; embedders must do the same before indexing.
/// Library test processes also initialize lazily on their first capture.
pub fn pin_running_executable() -> Result<()> {
    running_executable().map(|_| ())
}

struct RunningExecutable {
    path: PathBuf,
    file: std::sync::Mutex<fs::File>,
    initial: Stamp,
    digest: String,
}

impl RunningExecutable {
    fn open() -> Result<Self> {
        Self::open_invoked(std::env::current_exe()?)
    }
    /// `path` is the executable's pathname as the process reports it.
    fn open_invoked(path: PathBuf) -> Result<Self> {
        // procfs opens the executing inode even after an atomic pathname swap.
        // On macOS retain an open descriptor before any later upgrade.
        #[cfg(target_os = "linux")]
        let file = fs::File::open("/proc/self/exe")?;
        // macOS reports the pathname the process was invoked by, which may be a
        // symlink to the binary (#1173): resolve it once, then open the binary itself.
        #[cfg(not(target_os = "linux"))]
        let path = fs::canonicalize(&path)?;
        #[cfg(not(target_os = "linux"))]
        let file = {
            let mut options = fs::OpenOptions::new();
            options.read(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
            }
            options.open(&path)?
        };
        Self::from_file(path, file)
    }
    fn from_file(path: PathBuf, file: fs::File) -> Result<Self> {
        let initial = stamp(&file.metadata()?);
        ensure!(
            initial.kind == 2 && (1..=EXECUTABLE_MAX_BYTES).contains(&initial.len),
            "unsafe or oversized running executable"
        );
        let mut image = Self {
            path,
            file: std::sync::Mutex::new(file),
            initial,
            digest: String::new(),
        };
        image.digest = image.hash_file(&Arc::new(std::sync::atomic::AtomicBool::new(false)))?;
        Ok(image)
    }
    fn verify_stat(&self) -> Result<()> {
        let file = self
            .file
            .lock()
            .map_err(|_| anyhow::anyhow!("running executable lock poisoned"))?;
        self.check_file(&file)
    }
    /// The SHA-256 of the whole image, streamed in fixed chunks so memory stays bounded
    /// whatever the image's size (#1495). It equals [`hash`] of the image's bytes.
    fn hash_file(&self, cancel: &CancelFlag) -> Result<String> {
        use std::io::{Seek, SeekFrom};
        let mut file = self
            .file
            .lock()
            .map_err(|_| anyhow::anyhow!("running executable lock poisoned"))?;
        self.check_file(&file)?;
        file.seek(SeekFrom::Start(0))?;
        let mut digest = Sha256::new();
        let mut len = 0u64;
        let mut buffer = vec![0u8; 1024 * 1024];
        loop {
            check(cancel)?;
            let n = file.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            len += n as u64;
            ensure!(
                len <= EXECUTABLE_MAX_BYTES,
                "running executable exceeded byte limit"
            );
            digest.update(&buffer[..n]);
        }
        self.check_file(&file)?;
        ensure!(len == self.initial.len, "running executable bytes drift");
        Ok(hex::encode(digest.finalize()))
    }
    fn check_file(&self, file: &fs::File) -> Result<()> {
        let now = stamp(&file.metadata()?);
        // Unlinking the running inode changes ctime, not the executable bytes.
        // Preserve the initial input observation while checking stable identity
        // and content both at admission and at the final cutoff.
        ensure!(
            now.kind == self.initial.kind && now.len == self.initial.len,
            "running executable metadata drift"
        );
        #[cfg(unix)]
        ensure!(
            now.dev == self.initial.dev
                && now.ino == self.initial.ino
                && now.mtime == self.initial.mtime,
            "running executable inode or mtime drift"
        );
        Ok(())
    }
}

static RUNNING_EXECUTABLE: std::sync::OnceLock<
    std::result::Result<Arc<RunningExecutable>, String>,
> = std::sync::OnceLock::new();

fn running_executable() -> Result<Arc<RunningExecutable>> {
    RUNNING_EXECUTABLE
        .get_or_init(|| {
            RunningExecutable::open()
                .map(Arc::new)
                .map_err(|error| format!("{error:#}"))
        })
        .as_ref()
        .map(Arc::clone)
        .map_err(|message| anyhow::anyhow!(message.clone()))
}

#[derive(Debug)]
pub(crate) struct SourceInputDrift(pub(crate) &'static str);
impl std::fmt::Display for SourceInputDrift {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for SourceInputDrift {}

/// A changed source inventory invalidates only this captured snapshot. A FIFO
/// owner may retry the same accepted row after proving no publication committed.
#[derive(Debug)]
pub(crate) struct WorkspaceInventoryDrift;
impl std::fmt::Display for WorkspaceInventoryDrift {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("workspace inventory drift")
    }
}
impl std::error::Error for WorkspaceInventoryDrift {}

/// Bytes and complete admission inventory are retained until the final cutoff.
/// No source is physically opened again during validation.
pub struct Capture {
    admission_root: PathBuf,
    root_stamp: Stamp,
    root: PathBuf,
    inventory: BTreeMap<PathBuf, Stamp>,
    inputs: BTreeMap<PathBuf, Option<Stamp>>,
    pub files: Vec<SourceFile>,
    pub source_operations: BTreeMap<String, SourceOperations>,
    graph_projections: AtomicUsize,
    pub hashes: BTreeMap<String, String>,
    // One admitted immutable executable byte allocation and one SHA-256 pass.
    // The private identity binds the cached digest to this exact captured Arc.
    executable_path: PathBuf,
    executable_bytes: Option<Arc<[u8]>>,
    executable_digest: String,
    running_executable: Option<Arc<RunningExecutable>>,
    input_bytes: BTreeMap<PathBuf, Option<Arc<[u8]>>>,
    /// Oversized config inputs and non-regular ignore inputs admitted unread.
    skipped_inputs: BTreeSet<PathBuf>,
    /// The ignore-file cap the walk used; verification re-walks with it (#586).
    ignore_cap: u64,
    reconcile_options: crate::indexer::ReconcileOptions,
    /// Whether each Rust module's file is among `files` (#2154). Empty until a publication
    /// asks for it.
    module_files: crate::module_files::ModuleFiles,
}
impl Capture {
    pub fn admit(
        options: &IndexOptions,
        cancel: &CancelFlag,
        progress: &impl Fn(IndexProgress),
    ) -> Result<Self> {
        let running = running_executable()?;
        Self::admit_with_image(
            options,
            cancel,
            progress,
            running.path.clone(),
            Some(running),
        )
    }
    #[cfg(test)]
    fn admit_with_executable(
        options: &IndexOptions,
        cancel: &CancelFlag,
        progress: &impl Fn(IndexProgress),
        exe: PathBuf,
    ) -> Result<Self> {
        Self::admit_with_image(options, cancel, progress, exe, None)
    }
    fn admit_with_image(
        options: &IndexOptions,
        cancel: &CancelFlag,
        progress: &impl Fn(IndexProgress),
        exe: PathBuf,
        running_executable: Option<Arc<RunningExecutable>>,
    ) -> Result<Self> {
        check(cancel)?;
        let root_meta = metadata(&options.workspace_root)?.context("workspace root absent")?;
        ensure!(
            root_meta.kind == 1,
            "workspace root is not a real directory"
        );
        let root = fs::canonicalize(&options.workspace_root)?;
        check_rules_input_type(&root)?;
        // Config and ignore inputs are read for facts and admission rules, not as source, so
        // they have their own cap, not --max-file-bytes (owner ruling 2026-11-01, #581; #586).
        let config_cap = options
            .max_config_bytes
            .min(crate::skipped_config::CONFIG_INPUT_MAX_BYTES);
        let (inventory, sources, unread_ignores, project_configs) =
            walk(&root, config_cap, cancel)?;
        ensure!(
            !running_executable.is_some() || !sources.contains(&exe),
            "running executable pathname conflicts with source"
        );
        let mut inputs = BTreeMap::new();
        let mut input_bytes = BTreeMap::new();
        let mut source_identities = BTreeSet::new();
        let mut input_identities = BTreeMap::new();
        for path in &sources {
            let item = inventory.get(path).context("missing source inventory")?;
            // Unread special files have no captured bytes to alias.
            if item.kind == 2
                && let Some(key) = identity(item)
            {
                ensure!(
                    source_identities.insert(key),
                    "duplicate source identity: {}",
                    path.display()
                );
            }
        }
        let mut skipped_inputs = BTreeSet::new();
        for name in root_inputs() {
            admit_input(
                root.join(name),
                config_cap,
                Some(&mut skipped_inputs),
                NonRegularInput::Refuse,
                cancel,
                &source_identities,
                &mut input_identities,
                &mut inputs,
                &mut input_bytes,
            )?;
        }
        for dir in inventory
            .iter()
            .filter(|(_, s)| s.kind == 1)
            .map(|(p, _)| p)
        {
            for name in [".gitignore", ".ignore"] {
                check(cancel)?;
                let path = dir.join(name);
                if let Some(observed) = unread_ignores.get(&path).filter(|item| item.kind != 2) {
                    if metadata(&path)?.as_ref() != Some(observed) {
                        return Err(SourceInputDrift("ignore input drift").into());
                    }
                    skipped_inputs.insert(path.clone());
                    inputs.insert(path.clone(), Some(observed.clone()));
                    input_bytes.insert(
                        path,
                        Some(Arc::from(
                            crate::skipped_config::NON_REGULAR_IGNORE_PLACEHOLDER,
                        )),
                    );
                } else {
                    admit_input(
                        path.clone(),
                        config_cap,
                        Some(&mut skipped_inputs),
                        // A non-regular entry was not observed by the walk. Classify
                        // the same stat that guards the open as drift, not refusal.
                        NonRegularInput::IgnoreDrift,
                        cancel,
                        &source_identities,
                        &mut input_identities,
                        &mut inputs,
                        &mut input_bytes,
                    )?;
                    if skipped_inputs.contains(&path) != unread_ignores.contains_key(&path)
                        || unread_ignores
                            .get(&path)
                            .is_some_and(|item| inputs[&path].as_ref() != Some(item))
                    {
                        return Err(SourceInputDrift("ignore input drift").into());
                    }
                }
            }
        }
        // scip-typescript names a module relative to the nearest package.json directory, so
        // nested package roots of JavaScript sources are admitted beside the root inputs
        // (owner ruling 2026-10-29, #443). Like the producer, only a regular file counts.
        // The other [`NESTED_CONFIG_INPUTS`] are admitted the same way, each above the
        // sources it configures.
        let nested = NESTED_CONFIG_INPUTS.iter().flat_map(|(name, extensions)| {
            nested_package_dirs(&root, &sources, extensions)
                .into_iter()
                .map(move |dir| dir.join(name))
        });
        for path in nested {
            if metadata(&path)?.is_some_and(|item| item.kind != 2) {
                continue;
            }
            admit_input(
                path,
                config_cap,
                Some(&mut skipped_inputs),
                NonRegularInput::Refuse,
                cancel,
                &source_identities,
                &mut input_identities,
                &mut inputs,
                &mut input_bytes,
            )?;
        }
        // `tsconfig.<name>.json` project configs (#1511), at the root and above JavaScript and
        // TypeScript sources, as the walk met them, at most `MAX_PROJECT_CONFIG_INPUTS`.
        let script_dirs = nested_package_dirs(&root, &sources, SCRIPT_EXTENSIONS);
        let project_configs = project_configs
            .into_iter()
            .filter(|path| {
                path.parent()
                    .is_some_and(|dir| dir == root || script_dirs.contains(dir))
            })
            .take(MAX_PROJECT_CONFIG_INPUTS);
        for path in project_configs {
            admit_input(
                path,
                config_cap,
                Some(&mut skipped_inputs),
                NonRegularInput::Refuse,
                cancel,
                &source_identities,
                &mut input_identities,
                &mut inputs,
                &mut input_bytes,
            )?;
        }
        // The linked native extractor is part of the running executable, not ambient PATH.
        if let Some(image) = running_executable.as_ref() {
            admit_running_executable(
                image,
                cancel,
                &source_identities,
                &mut input_identities,
                &mut inputs,
                &mut input_bytes,
            )?;
        } else {
            admit_input(
                exe.clone(),
                EXECUTABLE_MAX_BYTES,
                None,
                NonRegularInput::Refuse,
                cancel,
                &source_identities,
                &mut input_identities,
                &mut inputs,
                &mut input_bytes,
            )?;
        }
        let executable_bytes = if running_executable.is_some() {
            None
        } else {
            Some(
                input_bytes
                    .get(&exe)
                    .and_then(Option::as_ref)
                    .filter(|bytes| !bytes.is_empty())
                    .cloned()
                    .with_context(|| {
                        format!("running executable bytes unavailable: {}", exe.display())
                    })?,
            )
        };
        check(cancel)?;
        let executable_digest = if let Some(image) = running_executable.as_ref() {
            image.digest.clone()
        } else {
            hash(executable_bytes.as_ref().unwrap())
        };
        check(cancel)?;
        let mut files = Vec::new();
        let mut hashes = BTreeMap::new();
        let mut source_operations = BTreeMap::new();
        let mut total_bytes = 0u64;
        for (i, path) in sources.iter().enumerate() {
            check(cancel)?;
            let state = inventory
                .get(path)
                .context("source absent from inventory")?;
            let mut counts = SourceOperations::default();
            let language = language_of_path(path).context("unsupported source extension")?;
            // Keep unsupported source entries as coverage gaps, like oversized or non-UTF-8
            // sources (#576). Their absence from the evidence cannot prove a binding absent.
            let cap = options.max_file_bytes.min(256 * 1024 * 1024);
            let non_regular = state.kind == 3;
            let text = if non_regular {
                skipped_source::placeholder(language, Skip::NonRegular)
            } else if state.len > cap {
                skipped_source::placeholder(language, Skip::Oversized)
            } else {
                let bytes = regular_read(path, cap, state, cancel, Some(&mut counts))?;
                total_bytes += bytes.len() as u64;
                ensure!(
                    total_bytes <= 256 * 1024 * 1024,
                    "workspace source exceeds 256 MiB"
                );
                String::from_utf8(bytes)
                    .unwrap_or_else(|_| skipped_source::placeholder(language, Skip::NotUtf8))
            };
            let relative = path.strip_prefix(&root)?.to_str();
            let rel = if non_regular {
                // A skipped candidate still needs a representable document path.
                relative
                    .filter(|path| !path.contains('\\'))
                    .ok_or_else(|| unsupported_input(path))?
            } else {
                relative.context("non-UTF8 source path")?
            }
            .replace('\\', "/");
            let digest = hash(text.as_bytes());
            counts.hashes += 1;
            source_operations.insert(rel.clone(), counts);
            hashes.insert(rel.clone(), digest.clone());
            files.push(SourceFile {
                path: rel,
                hash: digest,
                language: language.into(),
                text,
            });
            progress(IndexProgress {
                phase: "scan".into(),
                completed: i + 1,
                total: sources.len(),
            });
        }
        let capture = Self {
            admission_root: options.workspace_root.clone(),
            root_stamp: root_meta,
            root,
            inventory,
            inputs,
            files,
            source_operations,
            graph_projections: AtomicUsize::new(0),
            hashes,
            executable_path: exe,
            executable_bytes,
            executable_digest,
            running_executable,
            input_bytes,
            skipped_inputs,
            ignore_cap: config_cap,
            reconcile_options: crate::indexer::ReconcileOptions::from(options),
            module_files: Default::default(),
        };
        capture.verify(cancel)?;
        Ok(capture)
    }
    /// Match an already verified capture to the watcher options and request root.
    /// The coordinator supplies its fresh admission or verified publication capture;
    /// this identity check must not repeat the capture's full inventory verification.
    pub(crate) fn covers_watcher_request(
        &self,
        options: &IndexOptions,
        root_device: &str,
        root_inode: &str,
    ) -> bool {
        #[cfg(unix)]
        if self.root_stamp.dev.to_string() != root_device
            || self.root_stamp.ino.to_string() != root_inode
        {
            return false;
        }
        #[cfg(not(unix))]
        let _ = (root_device, root_inode);
        (self.admission_root == options.workspace_root
            || std::fs::canonicalize(&options.workspace_root).ok() == Some(self.root.clone()))
            && self.reconcile_options == crate::indexer::ReconcileOptions::from(options)
    }

    /// A capture may feed exactly one graph projection. Cross-link validation is not projection.
    pub fn graph_projection_count(&self) -> usize {
        self.graph_projections.load(Ordering::Relaxed)
    }
    pub(crate) fn claim_graph_projection(&self) -> Result<()> {
        ensure!(
            self.graph_projections.fetch_add(1, Ordering::Relaxed) == 0,
            "a capture cannot project a graph twice"
        );
        Ok(())
    }
    pub fn verify(&self, cancel: &CancelFlag) -> Result<()> {
        check(cancel)?;
        ensure!(
            metadata(&self.admission_root)?.as_ref() == Some(&self.root_stamp),
            "workspace root drift"
        );
        check_rules_input_type(&self.root)?;
        let (inventory, _, unread_ignores, _) = walk(&self.root, self.ignore_cap, cancel)?;
        if inventory != self.inventory {
            return Err(WorkspaceInventoryDrift.into());
        }
        for (path, expected) in &self.inputs {
            check(cancel)?;
            if unread_ignores.get(path).is_some_and(|item| {
                !self.skipped_inputs.contains(path) || expected.as_ref() != Some(item)
            }) {
                return Err(SourceInputDrift("ignore input drift").into());
            }
            if path == &self.executable_path
                && let Some(image) = self.running_executable.as_ref()
            {
                ensure!(
                    path == &image.path && expected.as_ref() == Some(&image.initial),
                    "running executable observation drift"
                );
                ensure!(
                    self.input_bytes.get(path) == Some(&None),
                    "running executable input bytes unexpectedly populated"
                );
                image.verify_stat()?;
                continue;
            }
            if &metadata(path)? != expected {
                return Err(SourceInputDrift("input inventory drift").into());
            }
            // Relevant config, manifest, ignore and toolchain bytes can change
            // while a filesystem reports an unchanged stat. Do not infer their
            // equality from timestamps at the publication cutoff.
            // A config input admitted unread stays unread: its stat is its whole observation.
            if let Some(state) = expected
                .as_ref()
                .filter(|_| !self.skipped_inputs.contains(path))
            {
                let now = regular_read(path, self.input_cap(path), state, cancel, None)?;
                if self.input_bytes.get(path).and_then(Option::as_deref) != Some(now.as_slice()) {
                    return Err(SourceInputDrift("input contents drift").into());
                }
            }
        }
        check(cancel)?;
        Ok(())
    }
    /// The first look for the files of this capture's Rust modules (#2154), for a capture that
    /// will be published.
    pub(crate) fn look_for_modules(&self, cancel: &CancelFlag) -> Result<()> {
        self.module_files.look(&self.root, &self.files, cancel)
    }
    /// The second look, and a few more if they differ. What changes after it counts from the
    /// next publication on.
    pub(crate) fn settle_modules(&self, cancel: &CancelFlag) -> Result<()> {
        self.module_files.settle(&self.root, cancel)
    }
    /// Where the source at `relative` has its first `mod name;` whose file may not be indexed,
    /// by the last two looks.
    pub(crate) fn unclear_module(&self, relative: &str) -> Result<Option<usize>> {
        self.module_files.unclear(relative)
    }
    fn input_cap(&self, path: &Path) -> u64 {
        if path == self.executable_path {
            EXECUTABLE_MAX_BYTES
        } else {
            crate::skipped_config::CONFIG_INPUT_MAX_BYTES.max(16 * 1024 * 1024)
        }
    }
    pub(crate) fn physical_root(&self) -> &Path {
        &self.root
    }
    /// Each folder the walk went into, the root included, with its device and inode.
    pub(crate) fn walked_folders(&self) -> impl Iterator<Item = (&Path, (u64, u64))> {
        self.inventory
            .iter()
            .filter(|(_, item)| item.kind == 1)
            .filter_map(|(path, item)| Some((path.as_path(), identity(item)?)))
    }
    /// The rules this capture's walk applied, from its captured ignore files.
    pub(crate) fn admission_rules(&self) -> AdmissionRules {
        let dirs = self
            .inventory
            .iter()
            .filter(|(_, item)| item.kind == 1)
            .filter_map(|(dir, _)| {
                let paths = [".ignore", ".gitignore"].map(|name| dir.join(name));
                let read = |path: &PathBuf| {
                    self.bytes(path)
                        .filter(|_| !self.skipped_inputs.contains(path))
                };
                // Most folders have neither file, so no rules of their own.
                paths.iter().any(|path| read(path).is_some()).then(|| {
                    let matchers = paths.each_ref().map(|path| {
                        read(path).map_or_else(ignore::gitignore::Gitignore::empty, |bytes| {
                            ignore_matcher(dir, path, bytes)
                        })
                    });
                    (dir.clone(), matchers)
                })
            })
            .collect();
        AdmissionRules {
            root: self.root.clone(),
            dirs,
        }
    }
    pub(crate) fn path_qualification(&self) -> PathQualification {
        let mut skipped = self.skipped_inputs.clone();
        skipped.extend(
            self.files
                .iter()
                .filter(|file| skipped_source::skipped(&file.language, &file.text).is_some())
                .map(|file| self.root.join(&file.path)),
        );
        PathQualification {
            admission: self.admission_rules(),
            skipped,
        }
    }
    pub fn bytes(&self, path: &Path) -> Option<&[u8]> {
        self.input_bytes.get(path).and_then(|b| b.as_deref())
    }
    /// Stable process-start identity, not the pathname's later replacement.
    pub(crate) fn executable_path(&self) -> &Path {
        &self.executable_path
    }
    /// The executing image is backed by a startup-pinned descriptor and digest.
    /// Fixture-only path admissions still require their exact byte Arc.
    pub(crate) fn executable_digest(&self, path: &Path) -> Option<&str> {
        if path != self.executable_path.as_path() {
            return None;
        }
        let admitted = if let Some(image) = self.running_executable.as_ref() {
            self.inputs.get(path) == Some(&Some(image.initial.clone()))
                && self.input_bytes.get(path) == Some(&None)
                && self.executable_bytes.is_none()
                && self.executable_digest == image.digest
        } else {
            self.input_bytes
                .get(path)
                .and_then(Option::as_ref)
                .zip(self.executable_bytes.as_ref())
                .is_some_and(|(entry, original)| Arc::ptr_eq(entry, original))
        };
        admitted.then_some(self.executable_digest.as_str())
    }
    /// Fingerprint native inputs by their admitted roles. The executable uses
    /// its admitted Arc digest; do not rehash its bytes.
    pub(crate) fn native_input_fingerprints(&self) -> Result<BTreeMap<String, Option<String>>> {
        let mut result = BTreeMap::new();
        for (path, expected) in &self.inputs {
            let mut roles = Vec::new();
            if path == &self.executable_path {
                roles.push(format!("executable:{}", path.to_string_lossy()));
            }
            if path.starts_with(&self.root) {
                let relative = path
                    .strip_prefix(&self.root)?
                    .to_str()
                    .context("non-UTF8 native input path")?
                    .replace('\\', "/");
                if matches!(
                    path.file_name().and_then(|name| name.to_str()),
                    Some(".gitignore" | ".ignore")
                ) {
                    roles.push(format!("ignore:{relative}"));
                } else if is_root_toolchain_input(relative.as_str()) {
                    roles.push(format!("toolchain:{relative}"));
                } else if is_root_input(relative.as_str())
                    || nested_config_input(&self.root, path)
                    || project_config_input(&self.root, path)
                {
                    roles.push(format!("config:{relative}"));
                }
            }
            if roles.is_empty() {
                continue;
            }
            let bytes = self
                .input_bytes
                .get(path)
                .context("missing admitted native input")?;
            let digest = match (expected, bytes) {
                (None, None) => None,
                (Some(stat), None)
                    if path == &self.executable_path && self.running_executable.is_some() =>
                {
                    ensure!(stat.kind == 2, "malformed admitted native executable");
                    Some(
                        self.executable_digest(path)
                            .context("native executable startup identity mismatch")?
                            .to_owned(),
                    )
                }
                (Some(stat), Some(bytes)) => {
                    ensure!(
                        (stat.kind == 2 && stat.len == bytes.len() as u64)
                            || self.skipped_inputs.contains(path),
                        "malformed admitted native input"
                    );
                    Some(if path == &self.executable_path {
                        self.executable_digest(path)
                            .context("native executable Arc identity mismatch")?
                            .to_owned()
                    } else {
                        hash(bytes)
                    })
                }
                _ => anyhow::bail!("native input bytes/stamp mismatch"),
            };
            for role in roles {
                ensure!(
                    result.insert(role, digest.clone()).is_none(),
                    "duplicate admitted native input role"
                );
            }
        }
        ensure!(
            result.keys().any(|key| key.starts_with("executable:")),
            "missing admitted native executable role"
        );
        ensure!(
            root_inputs().all(|name| {
                result.contains_key(&format!(
                    "{}:{name}",
                    if is_root_toolchain_input(name) {
                        "toolchain"
                    } else {
                        "config"
                    }
                ))
            }),
            "missing admitted native config/toolchain role"
        );
        Ok(result)
    }

    pub(crate) fn admitted_inputs(&self) -> impl Iterator<Item = (&Path, Option<&[u8]>)> {
        self.input_bytes
            .iter()
            .map(|(path, bytes)| (path.as_path(), bytes.as_deref()))
    }
    pub(crate) fn reconcile_options(&self) -> &crate::indexer::ReconcileOptions {
        &self.reconcile_options
    }
    pub(crate) fn source_stat(&self, relative: &str) -> Result<CaptureStat> {
        let path = self.root.join(relative);
        self.inventory
            .get(&path)
            .map(Stamp::persisted)
            .context("source absent from capture inventory")
    }
    pub(crate) fn persisted_inputs(&self) -> Result<BTreeMap<String, CaptureInputObservation>> {
        fn relative(root: &Path, path: &Path) -> Result<String> {
            Ok(path
                .strip_prefix(root)?
                .to_str()
                .context("non-UTF8 input path")?
                .replace('\\', "/"))
        }
        let mut result = BTreeMap::new();
        result.insert(
            "root:.".into(),
            CaptureInputObservation::Root {
                stat: self.root_stamp.persisted(),
            },
        );
        for (path, item) in &self.inventory {
            if item.kind == 1 {
                result.insert(
                    format!("directory:{}", relative(&self.root, path)?),
                    CaptureInputObservation::Directory {
                        stat: item.persisted(),
                    },
                );
            }
        }
        for (path, state) in &self.inputs {
            let mut roles = Vec::new();
            if path == &self.executable_path {
                roles.push(format!("executable:{}", path.to_string_lossy()));
            }
            if path.starts_with(&self.root) {
                let rel = relative(&self.root, path)?;
                if matches!(
                    path.file_name().and_then(|v| v.to_str()),
                    Some(".gitignore" | ".ignore")
                ) {
                    roles.push(format!("ignore:{rel}"));
                } else if is_root_toolchain_input(rel.as_str()) {
                    roles.push(format!("toolchain:{rel}"));
                } else if is_root_input(rel.as_str())
                    || nested_config_input(&self.root, path)
                    || project_config_input(&self.root, path)
                {
                    roles.push(format!("config:{rel}"));
                }
            }
            let observation = match state {
                None => CaptureInputObservation::Absent,
                Some(stat) => CaptureInputObservation::Present {
                    stat: stat.persisted(),
                    hash: if path == &self.executable_path && self.running_executable.is_some() {
                        self.executable_digest(path)
                            .context("running executable startup identity missing")?
                            .to_owned()
                    } else {
                        hash(
                            self.input_bytes
                                .get(path)
                                .and_then(Option::as_deref)
                                .context("present input bytes missing")?,
                        )
                    },
                },
            };
            ensure!(!roles.is_empty(), "capture input lacks a role");
            for role in roles {
                ensure!(
                    result.insert(role, observation.clone()).is_none(),
                    "duplicate capture input role"
                );
            }
        }
        // The producer hash of the extraction code this executable runs. A
        // rebuilt executable with an equal hash keeps the selected facts.
        result.insert(
            EXTRACTOR_INPUT_KEY.into(),
            CaptureInputObservation::Extractor {
                hash: crate::native_evidence::extractor_hash(),
            },
        );
        Ok(result)
    }
}

/// Storage's view of the admitted capture (`store::admitted_capture`). Each method is the
/// inherent method or field of the same name.
impl crate::store::admitted_capture::AdmittedCapture for Capture {
    fn verify(&self, cancel: &CancelFlag) -> Result<()> {
        Capture::verify(self, cancel)
    }
    fn graph_projection_count(&self) -> usize {
        Capture::graph_projection_count(self)
    }
    fn claim_graph_projection(&self) -> Result<()> {
        Capture::claim_graph_projection(self)
    }
    fn source_operations(&self) -> &BTreeMap<String, SourceOperations> {
        &self.source_operations
    }
    fn source_stat(&self, relative: &str) -> Result<CaptureStat> {
        Capture::source_stat(self, relative)
    }
    fn look_for_modules(&self, cancel: &CancelFlag) -> Result<()> {
        Capture::look_for_modules(self, cancel)
    }
    fn settle_modules(&self, cancel: &CancelFlag) -> Result<()> {
        Capture::settle_modules(self, cancel)
    }
    fn unclear_module(&self, relative: &str) -> Result<Option<usize>> {
        Capture::unclear_module(self, relative)
    }
    fn files(&self) -> &[SourceFile] {
        &self.files
    }
    fn executable_path(&self) -> &Path {
        Capture::executable_path(self)
    }
    fn executable_digest(&self, path: &Path) -> Option<&str> {
        Capture::executable_digest(self, path)
    }
    fn reconcile_options(&self) -> &crate::indexer::ReconcileOptions {
        Capture::reconcile_options(self)
    }
    fn persisted_inputs(&self) -> Result<BTreeMap<String, CaptureInputObservation>> {
        Capture::persisted_inputs(self)
    }
    fn physical_root(&self) -> &Path {
        Capture::physical_root(self)
    }
    fn bytes(&self, path: &Path) -> Option<&[u8]> {
        Capture::bytes(self, path)
    }
    fn admitted_inputs(&self) -> Box<dyn Iterator<Item = (&Path, Option<&[u8]>)> + '_> {
        Box::new(Capture::admitted_inputs(self))
    }
    fn hashes(&self) -> &BTreeMap<String, String> {
        &self.hashes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture_records::{SCRIPT_EXTENSIONS, SOURCE_EXTENSIONS};
    use std::sync::{Arc, atomic::AtomicBool};

    /// #2005, #2060: the SQL finds exactly the TypeScript files whose twins the function names.
    #[test]
    fn twins_agree_in_both_directions() {
        use crate::semantic_records::{javascript_twins, typescript_twins_sql};
        let db = rusqlite::Connection::open_in_memory().unwrap();
        let sql = format!("SELECT ?1 IN {}", typescript_twins_sql("?2"));
        for (typescript, twins) in [
            ("a/x.ts", &["a/x.js", "a/x.jsx"][..]),
            ("a/x.tsx", &["a/x.js", "a/x.jsx"]),
            ("a/x.mts", &["a/x.mjs"]),
            ("a/x.cts", &["a/x.cjs"]),
        ] {
            assert_eq!(javascript_twins(typescript), twins);
            for javascript in [
                "a/x.js", "a/x.jsx", "a/x.mjs", "a/x.cjs", "a/xx.jsx", "x.js",
            ] {
                let found: bool = db
                    .query_row(&sql, [typescript, javascript], |row| row.get(0))
                    .unwrap();
                assert_eq!(
                    found,
                    twins.contains(&javascript),
                    "{typescript} {javascript}"
                );
            }
        }
        assert!(javascript_twins("a/x.js").is_empty());
    }

    #[test]
    fn language_of_path_covers_every_source_extension_and_fails_closed() {
        for (extension, language) in SOURCE_EXTENSIONS {
            assert_eq!(
                language_of_path(Path::new(&format!("dir/a.{extension}"))),
                Some(*language),
                "{extension}"
            );
        }
        assert_eq!(
            SOURCE_EXTENSIONS
                .iter()
                .filter(|(_, language)| *language == "typescript")
                .map(|(extension, _)| *extension)
                .collect::<Vec<_>>(),
            ["ts", "tsx", "mts", "cts"]
        );
        for extension in SCRIPT_EXTENSIONS {
            assert!(
                matches!(
                    language_of_path(Path::new(&format!("a.{extension}"))),
                    Some("javascript" | "typescript")
                ),
                "{extension}"
            );
        }
        for declaration in ["a.d.ts", "a.d.mts", "a.d.cts"] {
            assert_eq!(language_of_path(Path::new(declaration)), Some("typescript"));
        }
        for unknown in ["a.JSX", "a.TS", "a.Js", "a.go", "a", "Makefile", ".ts"] {
            assert_eq!(language_of_path(Path::new(unknown)), None, "{unknown}");
        }
        assert!(source(Path::new("a.jsx")));
        assert!(source(Path::new("a.tsx")));
    }

    #[test]
    fn verified_capture_matches_only_its_watcher_options_and_request_root() {
        let workspace = tempfile::tempdir().unwrap();
        let exe = tempfile::tempdir().unwrap();
        let binary = exe.path().join("extractor");
        fs::write(&binary, b"binary").unwrap();
        fs::write(workspace.path().join("a.js"), "function a() {}\n").unwrap();
        let options = IndexOptions::new(workspace.path().to_owned());
        let cancel = Arc::new(AtomicBool::new(false));
        let capture = Capture::admit_with_executable(&options, &cancel, &|_| {}, binary).unwrap();
        #[cfg(unix)]
        let (device, inode) = (
            capture.root_stamp.dev.to_string(),
            capture.root_stamp.ino.to_string(),
        );
        #[cfg(not(unix))]
        let (device, inode) = (String::new(), String::new());

        assert!(capture.covers_watcher_request(&options, &device, &inode));
        let mut different = options.clone();
        different.max_file_bytes /= 2;
        assert!(!capture.covers_watcher_request(&different, &device, &inode));
        let other_root = tempfile::tempdir().unwrap();
        different = options.clone();
        different.workspace_root = other_root.path().to_owned();
        assert!(!capture.covers_watcher_request(&different, &device, &inode));
        #[cfg(unix)]
        {
            assert!(!capture.covers_watcher_request(&options, "different", &inode));
            assert!(!capture.covers_watcher_request(&options, &device, "different"));
        }
    }

    #[test]
    fn input_inventory_drift_is_typed_without_source_inventory_change() {
        let workspace = tempfile::tempdir().unwrap();
        let exe = tempfile::tempdir().unwrap();
        let binary = exe.path().join("extractor");
        fs::write(&binary, b"binary").unwrap();
        fs::write(workspace.path().join("a.js"), "function a() {}\n").unwrap();
        let manifest = workspace.path().join("package.json");
        fs::write(&manifest, "{\"name\":\"before\"}\n").unwrap();
        let options = IndexOptions::new(workspace.path().to_owned());
        let cancel = Arc::new(AtomicBool::new(false));
        let changed = AtomicBool::new(false);
        let error = Capture::admit_with_executable(
            &options,
            &cancel,
            &|progress| {
                if progress.phase == "scan" && !changed.swap(true, Ordering::AcqRel) {
                    fs::write(&manifest, "{\"name\":\"after\"}\n").unwrap();
                }
            },
            binary,
        )
        .err()
        .unwrap();
        assert!(changed.load(Ordering::Acquire));
        assert_eq!(
            error.downcast_ref::<SourceInputDrift>().unwrap().0,
            "input inventory drift"
        );
    }

    #[cfg(unix)]
    #[test]
    fn input_alias_drift_is_typed() {
        let workspace = tempfile::tempdir().unwrap();
        let exe = tempfile::tempdir().unwrap();
        let binary = exe.path().join("extractor");
        fs::write(&binary, b"binary").unwrap();
        fs::write(workspace.path().join("a.js"), "function a() {}\n").unwrap();
        let manifest = workspace.path().join("package.json");
        fs::write(&manifest, "{\"name\":\"before\"}\n").unwrap();
        fs::hard_link(&manifest, workspace.path().join("tsconfig.json")).unwrap();
        let canonical = fs::canonicalize(&manifest).unwrap();
        let options = IndexOptions::new(workspace.path().to_owned());
        let cancel = Arc::new(AtomicBool::new(false));
        let error = with_source_read_hook(
            move |path, phase| {
                if path == canonical && phase == "alias" {
                    let replacement = canonical.with_extension("replacement");
                    fs::write(&replacement, "{\"name\":\"after\"}\n").unwrap();
                    fs::rename(replacement, &canonical).unwrap();
                }
            },
            || Capture::admit_with_executable(&options, &cancel, &|_| {}, binary),
        )
        .err()
        .unwrap();
        assert_eq!(
            error.downcast_ref::<SourceInputDrift>().unwrap().0,
            "input alias drift"
        );
    }

    /// #586 (owner ruling 2026-11-07): an ignore file over the config input cap is admitted
    /// unread and treated as absent. Its directory is walked under the remaining rules, the
    /// capture verifies, a change to it is drift, and under the cap its rules apply again.
    #[test]
    fn an_ignore_file_over_its_cap_is_unread_and_absent_for_matching() {
        let workspace = tempfile::tempdir().unwrap();
        let exe = tempfile::tempdir().unwrap();
        let binary = exe.path().join("extractor");
        fs::write(&binary, b"binary").unwrap();
        fs::write(workspace.path().join("a.js"), "function a() {}\n").unwrap();
        // The parent's rule still applies inside the directory.
        fs::write(workspace.path().join(".gitignore"), "skipped.js\n").unwrap();
        let sub = workspace.path().join("sub");
        fs::create_dir_all(sub.join("deep")).unwrap();
        fs::write(sub.join("b.js"), "function b() {}\n").unwrap();
        fs::write(sub.join("skipped.js"), "function s() {}\n").unwrap();
        fs::write(sub.join("deep/c.js"), "function c() {}\n").unwrap();
        let ignore = sub.join(".gitignore");
        fs::write(&ignore, format!("deep/\nb.js\n{}", "# x\n".repeat(100))).unwrap();
        let mut options = IndexOptions::new(workspace.path().to_owned());
        // A source cap smaller than the ignore file does not apply to it.
        options.max_file_bytes = 16;
        options.max_config_bytes = 256;
        let cancel = Arc::new(AtomicBool::new(false));
        let capture =
            Capture::admit_with_executable(&options, &cancel, &|_| {}, binary.clone()).unwrap();
        let paths: Vec<_> = capture.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["a.js", "sub/b.js", "sub/deep/c.js"]);
        let ignore = fs::canonicalize(&ignore).unwrap();
        assert_eq!(
            capture.bytes(&ignore),
            Some(crate::skipped_config::PLACEHOLDER)
        );
        let inputs = capture.persisted_inputs().unwrap();
        let CaptureInputObservation::Present { stat, hash } = &inputs["ignore:sub/.gitignore"]
        else {
            panic!("skipped ignore file must stay present");
        };
        assert_eq!(stat.size, 411);
        assert_eq!(hash, &crate::skipped_config::placeholder_hash());
        capture.native_input_fingerprints().unwrap();
        capture.verify(&cancel).unwrap();
        fs::write(&ignore, "deep/\nb.js\n").unwrap();
        assert!(capture.verify(&cancel).is_err());
        let capture = Capture::admit_with_executable(&options, &cancel, &|_| {}, binary).unwrap();
        let paths: Vec<_> = capture.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["a.js"]);
    }

    /// #586: a root ignore file over the cap is treated as absent like any other.
    #[test]
    fn a_root_ignore_file_over_its_cap_is_absent_for_matching() {
        let workspace = tempfile::tempdir().unwrap();
        let exe = tempfile::tempdir().unwrap();
        let binary = exe.path().join("extractor");
        fs::write(&binary, b"binary").unwrap();
        fs::write(workspace.path().join("a.js"), "function a() {}\n").unwrap();
        fs::write(
            workspace.path().join(".ignore"),
            format!("a.js\n{}", "# x\n".repeat(100)),
        )
        .unwrap();
        let mut options = IndexOptions::new(workspace.path().to_owned());
        options.max_config_bytes = 256;
        let cancel = Arc::new(AtomicBool::new(false));
        let capture = Capture::admit_with_executable(&options, &cancel, &|_| {}, binary).unwrap();
        let paths: Vec<_> = capture.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["a.js"]);
        let inputs = capture.persisted_inputs().unwrap();
        assert!(matches!(
            &inputs["ignore:.ignore"],
            CaptureInputObservation::Present { hash, .. }
                if hash == &crate::skipped_config::placeholder_hash()
        ));
        capture.verify(&cancel).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn an_ignore_file_linked_after_rules_load_is_typed_drift() {
        for (relative, was_regular) in [(".gitignore", true), ("sub/.ignore", false)] {
            let workspace = tempfile::tempdir().unwrap();
            let root = fs::canonicalize(workspace.path()).unwrap();
            let outside = tempfile::tempdir().unwrap();
            let binary = outside.path().join("extractor");
            let target = outside.path().join("target");
            fs::write(&binary, b"binary").unwrap();
            fs::write(&target, b"a.js\n").unwrap();
            fs::create_dir(root.join("sub")).unwrap();
            let ignore = root.join(relative);
            let source = ignore.with_file_name("a.js");
            fs::write(&source, "function a() {}\n").unwrap();
            if was_regular {
                fs::write(&ignore, "# no exclusions\n").unwrap();
            }
            let options = IndexOptions::new(root);
            let cancel = CancelFlag::default();
            let link = ignore.clone();
            let error = with_source_read_hook(
                move |input, phase| {
                    if input == source && phase == "walk" {
                        if was_regular {
                            fs::remove_file(&link).unwrap();
                        }
                        std::os::unix::fs::symlink(&target, &link).unwrap();
                    }
                },
                || Capture::admit_with_executable(&options, &cancel, &|_| {}, binary.clone()),
            )
            .err()
            .expect("a newly non-regular ignore input must invalidate the capture");
            assert_eq!(
                error
                    .downcast_ref::<SourceInputDrift>()
                    .map(|drift| drift.0),
                Some("ignore input drift"),
                "{relative}: {error:#}"
            );

            let capture =
                Capture::admit_with_executable(&options, &cancel, &|_| {}, binary).unwrap();
            assert_eq!(capture.files.len(), 1, "linked rules must not apply");
            assert_eq!(
                capture.bytes(&ignore),
                Some(crate::skipped_config::NON_REGULAR_IGNORE_PLACEHOLDER)
            );
            capture.verify(&cancel).unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_root_config_inputs_are_typed_failures_before_open() {
        let workspace = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(workspace.path()).unwrap();
        let outside = tempfile::tempdir().unwrap();
        let binary = outside.path().join("extractor");
        let target = outside.path().join("target");
        fs::write(&binary, b"binary").unwrap();
        fs::write(&target, b"a.js\n").unwrap();
        fs::write(root.join("a.js"), "function a() {}\n").unwrap();
        let mut options = IndexOptions::new(root.clone());
        let cancel = CancelFlag::default();
        fs::create_dir(root.join(".trellis")).unwrap();
        for relative in [crate::capture_records::RULES_PATH, "package.json"] {
            let path = root.join(relative);
            std::os::unix::fs::symlink(&target, &path).unwrap();
            let link = path.clone();
            with_source_read_hook(
                move |input, phase| {
                    assert!(input != link || phase != "open", "opened {input:?}");
                },
                || {
                    // In particular, a long link must not be admitted through the
                    // oversized-input path.
                    for cap in [1, 1024] {
                        options.max_config_bytes = cap;
                        let error = Capture::admit_with_executable(
                            &options,
                            &cancel,
                            &|_| {},
                            binary.clone(),
                        )
                        .err()
                        .expect("a symlink in an admission role must be refused");
                        assert_unsupported_input(&error, &path);
                    }
                },
            );
            fs::remove_file(path).unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn bounded_reader_refuses_nonregular_stamp_before_open() {
        let workspace = tempfile::tempdir().unwrap();
        let path = workspace.path().join("input");
        std::os::unix::fs::symlink("target", &path).unwrap();
        let stamp = metadata(&path).unwrap().unwrap();
        let error = with_source_read_hook(
            |input, phase| assert_ne!(phase, "open", "opened {input:?}"),
            || regular_read(&path, 1024, &stamp, &CancelFlag::default(), None),
        )
        .unwrap_err();
        assert_unsupported_input(&error, &path);
    }

    fn assert_unsupported_input(error: &anyhow::Error, path: &Path) {
        use crate::store::requests::{RequestKind, stored_failure};
        assert_eq!(
            stored_failure(RequestKind::Index, error),
            "index_failed: unsupported input type"
        );
        assert!(
            format!("{error:#}").contains(&format!("{path:?}")),
            "{error:#}"
        );
    }

    /// #586: the walk reads ignore files itself, so it never opens a non-regular one. A FIFO
    /// `.gitignore` must not block capture and must be kept as an unread observation.
    #[test]
    fn a_fifo_ignore_file_is_admitted_without_being_opened() {
        let workspace = tempfile::tempdir().unwrap();
        let exe = tempfile::tempdir().unwrap();
        let binary = exe.path().join("extractor");
        fs::write(&binary, b"binary").unwrap();
        fs::write(workspace.path().join("a.js"), "function a() {}\n").unwrap();
        let fifo = workspace.path().join(".gitignore");
        let c_path = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
        let options = IndexOptions::new(workspace.path().to_owned());
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let cancel = Arc::new(AtomicBool::new(false));
            let capture = Capture::admit_with_executable(&options, &cancel, &|_| {}, binary);
            let _ = sender.send(capture);
        });
        let capture = receiver
            .recv_timeout(std::time::Duration::from_secs(60))
            .expect("capture blocked on a FIFO ignore file")
            .expect("a FIFO ignore file must not block admission");
        let fifo = fs::canonicalize(workspace.path())
            .unwrap()
            .join(".gitignore");
        assert_eq!(
            capture.bytes(&fifo),
            Some(crate::skipped_config::NON_REGULAR_IGNORE_PLACEHOLDER)
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_source_replaced_during_walk_is_typed_drift() {
        let workspace = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(workspace.path()).unwrap();
        let path = root.join("a.js");
        fs::write(&path, "function a() {}\n").unwrap();
        let error = with_source_read_hook(
            move |input, phase| {
                if input == path && phase == "walk" {
                    fs::remove_file(input).unwrap();
                    std::os::unix::fs::symlink("missing", input).unwrap();
                }
            },
            || walk(&root, 1024, &CancelFlag::default()),
        )
        .unwrap_err();
        assert_eq!(
            error.downcast_ref::<SourceInputDrift>().unwrap().0,
            "source type drift during walk"
        );
    }

    #[cfg(unix)]
    #[test]
    fn nonregular_source_with_backslash_path_is_refused_after_regular_one_indexes() {
        let workspace = tempfile::tempdir().unwrap();
        let exe = tempfile::tempdir().unwrap();
        let binary = exe.path().join("extractor");
        fs::write(&binary, b"binary").unwrap();
        let root = fs::canonicalize(workspace.path()).unwrap();
        let path = root.join("a\\b.js");
        let options = IndexOptions::new(root);
        let admit = || {
            Capture::admit_with_executable(
                &options,
                &CancelFlag::default(),
                &|_| {},
                binary.clone(),
            )
        };
        fs::write(&path, "function a() {}\n").unwrap();
        assert_eq!(admit().unwrap().files[0].path, "a/b.js");
        fs::remove_file(&path).unwrap();
        let name = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        assert_unsupported_input(&admit().err().expect("unrepresentable FIFO"), &path);
    }

    /// #582: an input over its cap that is not admitted unread fails as the typed
    /// `limit_exceeded: input bytes`, never an untyped error, and is never opened.
    #[test]
    fn an_input_over_its_cap_is_typed_limit_exceeded() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("input");
        fs::write(&path, "x".repeat(300)).unwrap();
        let (mut identities, mut inputs, mut input_bytes) =
            (BTreeMap::new(), BTreeMap::new(), BTreeMap::new());
        let opened = std::rc::Rc::new(std::cell::Cell::new(0));
        let seen = opened.clone();
        let error = with_source_read_hook(
            move |_: &Path, phase: &str| {
                if phase == "open" {
                    seen.set(seen.get() + 1);
                }
            },
            || {
                admit_input(
                    path.clone(),
                    256,
                    None,
                    NonRegularInput::Refuse,
                    &Arc::new(AtomicBool::new(false)),
                    &BTreeSet::new(),
                    &mut identities,
                    &mut inputs,
                    &mut input_bytes,
                )
            },
        )
        .unwrap_err();
        assert_eq!(opened.get(), 0);
        let typed = error
            .chain()
            .find_map(|cause| cause.downcast_ref::<crate::store::requests::TypedFailure>())
            .expect("typed failure");
        assert_eq!(
            (typed.code, typed.detail.as_str()),
            ("limit_exceeded", "input bytes")
        );
        assert!(inputs.is_empty() && input_bytes.is_empty());
    }

    /// #581: a config input over its cap is admitted unread. It is never opened, its stat is
    /// kept and the placeholder is its bytes; the capture verifies without reading it, and a
    /// change to it is still drift.
    #[test]
    fn a_config_input_over_its_cap_is_admitted_unread() {
        let workspace = tempfile::tempdir().unwrap();
        let exe = tempfile::tempdir().unwrap();
        let binary = exe.path().join("extractor");
        fs::write(&binary, b"binary").unwrap();
        fs::write(workspace.path().join("a.js"), "function a() {}\n").unwrap();
        fs::write(workspace.path().join("package.json"), "{}\n").unwrap();
        let lock = workspace.path().join("package-lock.json");
        fs::write(&lock, "x".repeat(300)).unwrap();
        let lock = fs::canonicalize(&lock).unwrap();
        let mut options = IndexOptions::new(workspace.path().to_owned());
        options.max_config_bytes = 256;
        let cancel = Arc::new(AtomicBool::new(false));
        let opened = std::rc::Rc::new(std::cell::Cell::new(0));
        let hook = |opened: std::rc::Rc<std::cell::Cell<i32>>, lock: PathBuf| {
            move |path: &Path, phase: &str| {
                if path == lock && phase == "open" {
                    opened.set(opened.get() + 1);
                }
            }
        };
        let capture = with_source_read_hook(hook(opened.clone(), lock.clone()), || {
            Capture::admit_with_executable(&options, &cancel, &|_| {}, binary)
        })
        .unwrap();
        assert_eq!(opened.get(), 0);
        assert_eq!(
            capture.bytes(&lock),
            Some(crate::skipped_config::PLACEHOLDER)
        );
        let inputs = capture.persisted_inputs().unwrap();
        let CaptureInputObservation::Present { stat, hash } = &inputs["config:package-lock.json"]
        else {
            panic!("skipped input must stay present");
        };
        assert_eq!(stat.size, 300);
        assert_eq!(hash, &crate::skipped_config::placeholder_hash());
        // The manifest under the cap is read as usual.
        assert!(matches!(
            &inputs["config:package.json"],
            CaptureInputObservation::Present { hash, .. } if hash == &super::hash(b"{}\n")
        ));
        capture.native_input_fingerprints().unwrap();
        with_source_read_hook(hook(opened.clone(), lock.clone()), || {
            capture.verify(&cancel)
        })
        .unwrap();
        assert_eq!(opened.get(), 0);
        fs::write(&lock, "y".repeat(400)).unwrap();
        let error = capture.verify(&cancel).unwrap_err();
        assert_eq!(
            error.downcast_ref::<SourceInputDrift>().unwrap().0,
            "input inventory drift"
        );
    }

    /// #1511: `tsconfig.<name>.json` project configs are config inputs at the root and above
    /// JavaScript and TypeScript sources, as the walk meets them, at most
    /// `MAX_PROJECT_CONFIG_INPUTS` in path order.
    #[test]
    fn project_configs_are_admitted_at_the_root_and_above_script_sources() {
        let workspace = tempfile::tempdir().unwrap();
        let exe = tempfile::tempdir().unwrap();
        let binary = exe.path().join("extractor");
        fs::write(&binary, b"binary").unwrap();
        let root = workspace.path();
        for (path, text) in [
            ("src/main.ts", "export const a = 1;\n"),
            ("tsconfig.json", "{}"),
            ("tsconfig.app.json", "{\"files\": [\"src/main.ts\"]}"),
            ("tsconfig.spec.json", "{}"),
            ("apps/web/src/index.ts", "export const b = 1;\n"),
            ("apps/web/tsconfig.lib.json", "{}"),
            // Not project configs, or not above a script source, or ignored.
            ("tsconfig..json", "{}"),
            ("tsconfig.json.bak", "{}"),
            ("docs/tsconfig.docs.json", "{}"),
            ("py/tsconfig.py.json", "{}"),
            ("py/a.py", "a = 1\n"),
            ("ignored/tsconfig.x.json", "{}"),
            ("ignored/x.ts", "export const x = 1;\n"),
            (".gitignore", "ignored/\n"),
        ] {
            fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
            fs::write(root.join(path), text).unwrap();
        }
        let options = IndexOptions::new(root.to_owned());
        let cancel = Arc::new(AtomicBool::new(false));
        let capture =
            Capture::admit_with_executable(&options, &cancel, &|_| {}, binary.clone()).unwrap();
        let inputs = capture.persisted_inputs().unwrap();
        let configs: Vec<&str> = inputs
            .iter()
            .filter(|(_, observed)| matches!(observed, CaptureInputObservation::Present { .. }))
            .filter_map(|(key, _)| key.strip_prefix("config:"))
            .filter(|path| path.contains("tsconfig."))
            .collect();
        assert_eq!(
            configs,
            [
                "apps/web/tsconfig.lib.json",
                "tsconfig.app.json",
                "tsconfig.json",
                "tsconfig.spec.json"
            ]
        );
        assert!(matches!(
            &inputs["config:tsconfig.app.json"],
            CaptureInputObservation::Present { hash, .. }
                if hash == &super::hash(b"{\"files\": [\"src/main.ts\"]}")
        ));
        capture.native_input_fingerprints().unwrap();
        capture.verify(&cancel).unwrap();
        // An edit is an input change.
        fs::write(root.join("tsconfig.app.json"), "{\"files\": []}").unwrap();
        assert!(capture.verify(&cancel).is_err());

        // At most `MAX_PROJECT_CONFIG_INPUTS`, the first in path order.
        let many = tempfile::tempdir().unwrap();
        fs::write(many.path().join("a.ts"), "export const a = 1;\n").unwrap();
        for n in 0..=MAX_PROJECT_CONFIG_INPUTS {
            fs::write(many.path().join(format!("tsconfig.p{n:03}.json")), "{}").unwrap();
        }
        let capture = Capture::admit_with_executable(
            &IndexOptions::new(many.path().to_owned()),
            &cancel,
            &|_| {},
            binary,
        )
        .unwrap();
        let inputs = capture.persisted_inputs().unwrap();
        let admitted: Vec<&String> = inputs
            .keys()
            .filter(|key| key.starts_with("config:tsconfig.p"))
            .collect();
        assert_eq!(admitted.len(), MAX_PROJECT_CONFIG_INPUTS);
        assert_eq!(
            admitted.last().unwrap().as_str(),
            format!("config:tsconfig.p{:03}.json", MAX_PROJECT_CONFIG_INPUTS - 1)
        );
    }

    #[test]
    fn same_stat_input_bytes_mismatch_is_typed_contents_drift() {
        let workspace = tempfile::tempdir().unwrap();
        let exe = tempfile::tempdir().unwrap();
        let binary = exe.path().join("extractor");
        fs::write(&binary, b"binary").unwrap();
        fs::write(workspace.path().join("a.js"), "function a() {}\n").unwrap();
        let manifest = workspace.path().join("package.json");
        fs::write(&manifest, "{\"name\":\"same\"}\n").unwrap();
        let options = IndexOptions::new(workspace.path().to_owned());
        let cancel = Arc::new(AtomicBool::new(false));
        let mut capture =
            Capture::admit_with_executable(&options, &cancel, &|_| {}, binary).unwrap();
        let key = fs::canonicalize(workspace.path())
            .unwrap()
            .join("package.json");
        capture
            .input_bytes
            .insert(key, Some(Arc::from(b"different cached bytes".as_slice())));
        let error = capture.verify(&cancel).unwrap_err();
        assert_eq!(
            error.downcast_ref::<SourceInputDrift>().unwrap().0,
            "input contents drift"
        );
    }

    #[test]
    fn genuine_open_error_with_unchanged_input_stamp_is_not_drift() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("package.json");
        fs::write(&path, "{}\n").unwrap();
        let expected = metadata(&path).unwrap().unwrap();
        let error = open_error(
            &path,
            &expected,
            std::io::Error::from(std::io::ErrorKind::PermissionDenied),
        )
        .unwrap_err();
        assert!(error.downcast_ref::<SourceInputDrift>().is_none());
        assert_eq!(
            error
                .root_cause()
                .downcast_ref::<std::io::Error>()
                .unwrap()
                .kind(),
            std::io::ErrorKind::PermissionDenied
        );
    }

    #[test]
    fn pinned_executable_keeps_running_inode_after_path_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let live = dir.path().join("native-bin");
        fs::write(&live, b"old executing binary").unwrap();
        let image =
            RunningExecutable::from_file(live.clone(), fs::File::open(&live).unwrap()).unwrap();
        let startup_digest = hash(b"old executing binary");
        assert_eq!(image.digest, startup_digest);
        image.verify_stat().unwrap();
        fs::write(dir.path().join("replacement"), b"new pathname binary").unwrap();
        fs::rename(dir.path().join("replacement"), &live).unwrap();
        image.verify_stat().unwrap();
        assert_eq!(image.digest, startup_digest);
        assert_eq!(fs::read(&live).unwrap(), b"new pathname binary");
    }
    #[test]
    fn pinned_executable_refuses_in_place_stat_mutation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("native-bin");
        fs::write(&path, b"old executing binary").unwrap();
        let image =
            RunningExecutable::from_file(path.clone(), fs::File::open(&path).unwrap()).unwrap();
        fs::write(&path, b"new larger executable binary").unwrap();
        let error = image.verify_stat().unwrap_err();
        assert!(error.downcast_ref::<SourceInputDrift>().is_none());
        assert!(
            error.to_string().contains("executable"),
            "changing the pinned inode must fail its stat check: {error:#}"
        );
    }
    #[test]
    fn executable_bound_admits_over_512_mib_and_refuses_over_the_cap() {
        // Sparse files: no image bytes are written, only the length is set (#1495).
        let dir = tempfile::tempdir().unwrap();
        let big = dir.path().join("debug-test-bin");
        let file = fs::File::create(&big).unwrap();
        file.set_len(512 * 1024 * 1024 + 1).unwrap();
        drop(file);
        let image =
            RunningExecutable::from_file(big.clone(), fs::File::open(&big).unwrap()).unwrap();
        image.verify_stat().unwrap();
        assert_eq!(image.initial.len, 512 * 1024 * 1024 + 1);
        fs::remove_file(&big).unwrap();

        let huge = dir.path().join("oversized-bin");
        let file = fs::File::create(&huge).unwrap();
        file.set_len(EXECUTABLE_MAX_BYTES + 1).unwrap();
        drop(file);
        let error = RunningExecutable::from_file(huge.clone(), fs::File::open(&huge).unwrap())
            .err()
            .unwrap();
        assert!(
            error.to_string().contains("oversized running executable"),
            "{error:#}"
        );
        fs::remove_file(&huge).unwrap();
    }
    #[test]
    fn streamed_executable_digest_equals_the_whole_buffer_hash() {
        // Longer than one read chunk, and not a multiple of it.
        let bytes: Vec<u8> = (0..(2 * 1024 * 1024 + 4099))
            .map(|i: u32| (i.wrapping_mul(2_654_435_761) >> 24) as u8)
            .collect();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("native-bin");
        fs::write(&path, &bytes).unwrap();
        let image =
            RunningExecutable::from_file(path.clone(), fs::File::open(&path).unwrap()).unwrap();
        assert_eq!(image.digest, hash(&bytes));
        assert_eq!(image.digest, hash(&fs::read(&path).unwrap()));
    }
    #[cfg(unix)]
    #[test]
    fn running_executable_opens_through_a_symlink_to_it() {
        // macOS reports the invoked pathname, so `trellis` run through a symlink to
        // its binary must still pin the binary's own inode (#1173).
        let real = std::env::current_exe().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("trellis");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let image = RunningExecutable::open_invoked(link.clone()).unwrap();
        image.verify_stat().unwrap();
        let direct = running_executable().unwrap();
        assert_eq!(image.initial, direct.initial);
        assert_eq!(image.digest, direct.digest);
        #[cfg(not(target_os = "linux"))]
        assert_eq!(image.path, fs::canonicalize(&real).unwrap());
    }
    #[test]
    fn missing_executable_refuses_admission() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("one.js"), "f();").unwrap();
        let missing = root.path().join("not-running-bin");
        let cancel = Arc::new(AtomicBool::new(false));
        let error = Capture::admit_with_executable(
            &IndexOptions::new(root.path().to_owned()),
            &cancel,
            &|_| {},
            missing,
        )
        .err()
        .expect("missing executable must fail admission");
        assert!(
            error.to_string().contains("running executable"),
            "{error:#}"
        );
    }
    #[test]
    fn nonregular_or_empty_executable_refuses_admission() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("one.js"), "f();").unwrap();
        let exe = root.path().join("fake-native-bin");
        fs::write(&exe, "").unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        assert!(
            Capture::admit_with_executable(
                &IndexOptions::new(root.path().to_owned()),
                &cancel,
                &|_| {},
                exe.clone(),
            )
            .is_err()
        );
        fs::remove_file(&exe).unwrap();
        std::os::unix::fs::symlink(root.path().join("one.js"), &exe).unwrap();
        assert!(
            Capture::admit_with_executable(
                &IndexOptions::new(root.path().to_owned()),
                &cancel,
                &|_| {},
                exe,
            )
            .is_err()
        );
    }
    #[test]
    fn executable_cutoff_and_stable_source_operation_counts() {
        let root = tempfile::tempdir().unwrap();
        let exe = root.path().join("fake-native-bin");
        fs::write(&exe, "native-v1").unwrap();
        fs::write(root.path().join("one.js"), "f();").unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let capture = Capture::admit_with_executable(
            &IndexOptions::new(root.path().to_owned()),
            &cancel,
            &|_| {},
            exe.clone(),
        )
        .unwrap();
        assert_eq!(
            capture.source_operations["one.js"],
            SourceOperations {
                opens: 1,
                complete_reads: 1,
                hashes: 1,
            }
        );
        assert_eq!(capture.bytes(&exe), Some(&b"native-v1"[..]));
        assert_eq!(
            capture.executable_digest(&exe),
            Some("d0f25cc40fe46416cf32b2e565dd9a5fbd979845a57297a3c78e0fc833048ba5")
        );
        capture.verify(&cancel).unwrap();
        fs::write(&exe, "native-v2").unwrap();
        assert!(
            capture
                .verify(&cancel)
                .unwrap_err()
                .to_string()
                .contains("drift")
        );
    }
    #[test]
    fn cached_executable_digest_rejects_wrong_path_and_replaced_arc() {
        let root = tempfile::tempdir().unwrap();
        let exe = root.path().join("fake-native-bin");
        fs::write(&exe, "native-v1").unwrap();
        fs::write(root.path().join("one.js"), "f();").unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let mut capture = Capture::admit_with_executable(
            &IndexOptions::new(root.path().to_owned()),
            &cancel,
            &|_| {},
            exe.clone(),
        )
        .unwrap();
        let admitted = capture
            .input_bytes
            .get(&exe)
            .unwrap()
            .as_ref()
            .unwrap()
            .clone();
        assert!(Arc::ptr_eq(
            &admitted,
            capture.executable_bytes.as_ref().unwrap()
        ));
        let digest = capture.executable_digest(&exe).unwrap().to_owned();
        assert_eq!(
            digest,
            "d0f25cc40fe46416cf32b2e565dd9a5fbd979845a57297a3c78e0fc833048ba5"
        );
        let wrong = root.path().join("forged-native-bin");
        capture
            .input_bytes
            .insert(wrong.clone(), Some(admitted.clone()));
        assert_eq!(
            capture.executable_digest(&wrong),
            None,
            "even the same Arc under a wrong executable path is not admitted"
        );
        let equal_bytes: Arc<[u8]> = Arc::from(admitted.as_ref());
        assert!(!Arc::ptr_eq(&admitted, &equal_bytes));
        capture.input_bytes.insert(exe.clone(), Some(equal_bytes));
        assert_eq!(
            capture.executable_digest(&exe),
            None,
            "forged equal bytes in a different Arc must fail closed"
        );
        capture
            .input_bytes
            .insert(exe.clone(), Some(Arc::from(&b"native-v2"[..])));
        assert_eq!(
            capture.executable_digest(&exe),
            None,
            "forged different bytes must fail closed"
        );
        capture.input_bytes.remove(&exe);
        assert_eq!(
            capture.executable_digest(&exe),
            None,
            "removed executable bytes must fail closed"
        );
        capture.input_bytes.insert(exe.clone(), Some(admitted));
        assert_eq!(capture.executable_digest(&exe), Some(digest.as_str()));
        capture.verify(&cancel).unwrap();
    }
    #[test]
    fn required_inputs_and_uncertain_sources_take_unconditional_hash_path() {
        let root = tempfile::tempdir().unwrap();
        let exe = root.path().join("fake-native-bin");
        fs::write(&exe, "native-v1").unwrap();
        fs::write(root.path().join("one.js"), "f();").unwrap();
        fs::write(root.path().join("package.json"), "{\"a\":1}").unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let options = IndexOptions::new(root.path().to_owned());
        let first =
            Capture::admit_with_executable(&options, &cancel, &|_| {}, exe.clone()).unwrap();
        fs::write(root.path().join("one.js"), "g();").unwrap();
        fs::write(root.path().join("package.json"), "{\"b\":2}").unwrap();
        let second = Capture::admit_with_executable(&options, &cancel, &|_| {}, exe).unwrap();

        let mut previous_inputs = first.persisted_inputs().unwrap();
        let mut current_inputs = second.persisted_inputs().unwrap();
        let key = "config:package.json";
        previous_inputs.retain(|candidate, _| candidate == key);
        current_inputs.retain(|candidate, _| candidate == key);
        let old_stat = match &previous_inputs[key] {
            CaptureInputObservation::Present { stat, .. } => stat.clone(),
            other => panic!("required config was not captured: {other:?}"),
        };
        match current_inputs.get_mut(key).unwrap() {
            CaptureInputObservation::Present { stat, .. } => *stat = old_stat,
            other => panic!("required config was not recaptured: {other:?}"),
        }
        let input_comparison = crate::store::compare_capture_observations(
            &BTreeMap::new(),
            &BTreeMap::new(),
            &previous_inputs,
            &current_inputs,
        );
        assert_eq!(input_comparison.stat_changed, 0);
        assert_eq!(input_comparison.hash_changed, 1);
        assert_eq!(input_comparison.unchanged_stat_input_hash_changed, 1);

        let mut uncertain = second.source_stat("one.js").unwrap();
        uncertain.mtime_seconds = None;
        uncertain.mtime_nanoseconds = None;
        uncertain.ctime_seconds = None;
        uncertain.ctime_nanoseconds = None;
        let previous_sources = BTreeMap::from([(
            "one.js".to_owned(),
            (first.files[0].hash.clone(), uncertain.clone()),
        )]);
        let current_sources = BTreeMap::from([(
            "one.js".to_owned(),
            (second.files[0].hash.clone(), uncertain),
        )]);
        let uncertain_comparison = crate::store::compare_capture_observations(
            &previous_sources,
            &current_sources,
            &BTreeMap::new(),
            &BTreeMap::new(),
        );
        assert_eq!(uncertain_comparison.stat_changed, 0);
        assert_eq!(uncertain_comparison.hash_changed, 1);
        assert_eq!(uncertain_comparison.uncertain_timestamp_hashed, 1);
        assert_ne!(first.files[0].text, second.files[0].text);
        assert_eq!(
            second.source_operations["one.js"],
            SourceOperations {
                opens: 1,
                complete_reads: 1,
                hashes: 1,
            }
        );
    }
}

#[cfg(test)]
#[path = "capture_partial_files_tests.rs"]
mod partial_files_tests;
