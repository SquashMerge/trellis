//! The gitoxide reader behind [`super::read_in_child`]: HEAD against the working tree.
//!
//! No program of the repository can start: the filter pipeline is built here without drivers, and
//! `gix`'s own diff, status and network features are off. Files of the checkout are read below an
//! open folder and never through a symbolic link ([`dir`]).
use super::*;
use gix::bstr::{BStr, BString, ByteSlice};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::sync::atomic::AtomicBool;
use std::{cell::Cell, fs, fs::File};

mod dir;
#[cfg(test)]
mod tests;
use dir::{Dir, Meta};

type R<T> = Result<T, GitReason>;

fn invalid<E>(_: E) -> GitReason {
    GitReason::InvalidRepository
}

/// What one read may cost beyond the child's deadline.
#[derive(Clone, Copy)]
struct Limits {
    /// Larger files are compared as they are, and have no text diff, as in Git.
    file: u64,
    /// From this many comparisons by content for renames, only equal files are paired.
    pairs: usize,
}
const LIMITS: Limits = Limits {
    file: 512 * 1024 * 1024,
    pairs: 250_000,
};

/// A repository, and the open folder that is its working tree.
struct Checkout {
    repo: gix::Repository,
    folder: File,
    limits: Limits,
}

#[cfg(test)]
type Hook = Box<dyn FnMut(&str)>;
#[cfg(test)]
thread_local! {
    static PAUSE: std::cell::RefCell<Option<Hook>> = const { std::cell::RefCell::new(None) };
}
/// Where a test changes the checkout during a read.
fn pause(_at: &str) {
    #[cfg(test)]
    PAUSE.with_borrow_mut(|hook| {
        if let Some(hook) = hook {
            hook(_at);
        }
    });
}

fn options() -> gix::open::Options {
    use gix::sec::Permission::{Allow, Deny};
    let mut permissions = gix::open::Permissions::all();
    permissions.env = gix::open::permissions::Environment {
        home: Allow,
        xdg_config_home: Allow,
        git_prefix: Deny,
        other: Deny,
        ssh_prefix: Deny,
        http_transport: Deny,
        identity: Deny,
        objects: Deny,
    };
    permissions.config.env = false; // GIT_CONFIG_COUNT and its keys
    // These two would start `git` to ask for its installation folder.
    permissions.config.git_binary = false;
    permissions.attributes.git_binary = false;
    gix::open::Options::default()
        .permissions(permissions)
        // One basis for status, renames and diffs: the objects that HEAD's tree names.
        .config_overrides(["core.useReplaceRefs=false"])
}

/// Open the repository at `root`. `folder`: `root`, if it is open already.
fn open(root: &Path, folder: Option<File>) -> R<Checkout> {
    match fs::symlink_metadata(root.join(".git")) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !root.join("HEAD").exists() => {
            return Err(GitReason::NotRepository);
        }
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            return Err(GitReason::Unreadable);
        }
        _ => {}
    }
    let folder = match folder {
        Some(folder) => folder,
        None => dir::root(root).map_err(|_| GitReason::Unreadable)?,
    };
    let repo = gix::open_opts(root, options()).map_err(invalid)?;
    if repo.git_dir_trust() != gix::sec::Trust::Full {
        return Err(GitReason::InvalidRepository);
    }
    // gix ignores extensions that it doesn't know, for example reftable refs. The format is what
    // the repository's own config says, not a file that it includes.
    let own = |meta: &gix::config::file::Metadata| {
        meta.source == gix::config::Source::Local && meta.level == 0
    };
    let config = repo.config_snapshot();
    let refs = config
        .plumbing()
        .string_filter("extensions.refStorage", own);
    if refs.is_some_and(|format| format != "files") {
        return Err(GitReason::InvalidRepository);
    }
    // `core.worktree` must not lead anywhere else, and the folder must still be the same one.
    let workdir = repo.workdir().ok_or(GitReason::InvalidRepository)?;
    let workdir = fs::metadata(workdir).map_err(|_| GitReason::Unreadable)?;
    let opened = folder.metadata().map_err(|_| GitReason::Unreadable)?;
    if (workdir.dev(), workdir.ino()) != (opened.dev(), opened.ino()) {
        return Err(GitReason::InvalidRepository);
    }
    Ok(Checkout {
        repo,
        folder,
        limits: LIMITS,
    })
}

fn head_summary(repo: &gix::Repository) -> R<(gix::ObjectId, HeadSummary)> {
    let head = repo.head().map_err(invalid)?;
    if head.is_unborn() {
        return Err(GitReason::UnbornHead);
    }
    let id = head.id().ok_or(GitReason::InvalidRepository)?.detach();
    repo.find_commit(id).map_err(invalid)?;
    let referent = head.referent_name().map(|n| n.to_owned());
    let name = match &referent {
        None => None,
        Some(full) => Some(
            full.shorten()
                .to_str()
                .map_err(|_| GitReason::UnsupportedPath)?
                .to_owned(),
        ),
    };
    let mut upstream = None;
    if let (Some(full), Some(name)) = (&referent, &name) {
        let config = repo.config_snapshot();
        let set = |key: &str| {
            config
                .string(format!("branch.{name}.{key}").as_str())
                .is_some()
        };
        if set("remote") || set("merge") {
            let lost = |_| GitReason::TrackingUnavailable;
            let fetch = gix::remote::Direction::Fetch;
            // The remote `.` is this repository: the merged branch is the upstream itself.
            let local = config
                .string(format!("branch.{name}.remote").as_str())
                .is_some_and(|r| r == ".");
            let tracking = if local {
                repo.branch_remote_ref_name(full.as_ref(), fetch)
            } else {
                repo.branch_remote_tracking_ref_name(full.as_ref(), fetch)
            }
            .ok_or(GitReason::TrackingUnavailable)?
            .map_err(lost)?;
            let base = repo
                .find_reference(tracking.as_ref())
                .map_err(lost)?
                .peel_to_id()
                .map_err(lost)?
                .detach();
            repo.find_commit(base)
                .map_err(|_| GitReason::TrackingUnavailable)?;
            let counts = repo.ahead_behind_counts(id, base).map_err(lost)?;
            upstream = Some(GitUpstream {
                name: tracking
                    .shorten()
                    .to_str()
                    .map_err(|_| GitReason::UnsupportedPath)?
                    .to_owned(),
                ahead: counts.ahead as usize,
                behind: counts.behind as usize,
                basis: "last_fetch".into(),
            });
        }
    }
    let commit = id.to_string();
    let head = GitHead {
        kind: if name.is_some() {
            GitHeadKind::Branch
        } else {
            GitHeadKind::Detached
        },
        name,
        short_commit: commit[..7].to_owned(),
        commit,
    };
    Ok((id, HeadSummary { head, upstream }))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    File,
    Executable,
    Link,
    Repository,
}

impl Kind {
    fn of(mode: gix::object::tree::EntryMode) -> Option<Self> {
        use gix::object::tree::EntryKind;
        Some(match mode.kind() {
            EntryKind::Tree => return None,
            EntryKind::Blob => Kind::File,
            EntryKind::BlobExecutable => Kind::Executable,
            EntryKind::Link => Kind::Link,
            EntryKind::Commit => Kind::Repository,
        })
    }
}

/// One changed path: what HEAD has there and what the working tree has.
#[derive(Clone)]
struct Change {
    path: BString,
    previous: Option<BString>,
    old: Option<(Kind, gix::ObjectId)>,
    new: Option<Kind>,
    /// The content is this staged object: the file is left out of the checkout.
    staged: Option<gix::ObjectId>,
    /// The index doesn't have it.
    untracked: bool,
}
impl Change {
    fn status(&self) -> GitChangeKind {
        match (&self.previous, self.old, self.new) {
            (Some(_), ..) => GitChangeKind::Renamed,
            (_, None, _) => GitChangeKind::Added,
            (_, _, None) => GitChangeKind::Deleted,
            _ => GitChangeKind::Modified,
        }
    }
}

fn native(path: &BStr) -> PathBuf {
    gix::path::from_bstr(path)
        .map(|p| p.into_owned())
        .unwrap_or_default()
}

struct Tree<'r> {
    repo: &'r gix::Repository,
    root: PathBuf,
    index: gix::worktree::Index,
    pipeline: gix::filter::plumbing::Pipeline,
    attributes: gix::AttributeStack<'r>,
    stat: gix::index::entry::stat::Options,
    executable_bit: bool,
    symlinks: bool,
    dir: Dir,
    limits: Limits,
    /// What the index has for files that aren't in the checkout on purpose.
    left_out: HashMap<BString, (Kind, gix::ObjectId)>,
    /// `ignore` of every submodule by path, once one is met.
    submodules: Option<HashMap<BString, gix::submodule::config::Ignore>>,
}

impl<'r> Tree<'r> {
    fn new(checkout: &'r Checkout) -> R<Self> {
        let repo = &checkout.repo;
        let index = repo.index_or_empty().map_err(invalid)?;
        let config = repo.config_snapshot();
        // Never `Repository::filter_pipeline`: it configures the repository's filter programs.
        let text = |key: &str| config.string(key).map(|v| v.to_string().to_lowercase());
        let auto_crlf = match text("core.autocrlf").as_deref() {
            Some("input") => gix::filter::plumbing::eol::AutoCrlf::Input,
            _ if config.boolean("core.autocrlf") == Some(true) => {
                gix::filter::plumbing::eol::AutoCrlf::Enabled
            }
            _ => gix::filter::plumbing::eol::AutoCrlf::Disabled,
        };
        let eol = match text("core.eol").as_deref() {
            Some("lf") => Some(gix::filter::plumbing::eol::Mode::Lf),
            Some("crlf") => Some(gix::filter::plumbing::eol::Mode::CrLf),
            _ => None,
        };
        let pipeline = gix::filter::plumbing::Pipeline::new(
            Default::default(),
            repo.object_hash(),
            gix::filter::plumbing::pipeline::Options {
                drivers: Vec::new(),
                eol_config: gix::filter::plumbing::eol::Configuration { auto_crlf, eol },
                encodings_with_roundtrip_check: Vec::new(),
                crlf_roundtrip_check: gix::filter::plumbing::pipeline::CrlfRoundTripCheck::Skip,
            },
        );
        let attributes = repo
            .attributes_only(
                &index,
                gix::worktree::stack::state::attributes::Source::WorktreeThenIdMapping,
            )
            .map_err(invalid)?;
        let root = repo.workdir().ok_or(GitReason::InvalidRepository)?;
        let mut left_out = HashMap::new();
        for entry in index.entries() {
            let path = entry.path(&index);
            safe(path.strip_suffix(b"/").unwrap_or(path).as_bstr())?;
            if entry.mode.is_sparse() {
                // A sparse index has a whole folder as one entry, with its final slash.
                for file in files(&repo.find_tree(entry.id).map_err(invalid)?)? {
                    let mut full = path.to_owned();
                    full.extend_from_slice(&file.0);
                    left_out.insert(full, (file.1, file.2));
                }
            } else if entry
                .flags
                .contains(gix::index::entry::Flags::SKIP_WORKTREE)
                && let Some(mode) = entry.mode.to_tree_entry_mode()
                && let Some(kind) = Kind::of(mode)
            {
                left_out.insert(path.to_owned(), (kind, entry.id));
            }
        }
        Ok(Self {
            repo,
            root: root.to_owned(),
            dir: Dir::new(checkout.folder.try_clone().map_err(io_error)?),
            limits: checkout.limits,
            left_out,
            submodules: None,
            pipeline,
            attributes,
            stat: repo.stat_options().map_err(invalid)?,
            // Not `Repository::filesystem_options`: it can write a probe link into the checkout.
            executable_bit: config.boolean("core.fileMode").unwrap_or(true),
            symlinks: config.boolean("core.symlinks").unwrap_or(true),
            index,
        })
    }

    fn metadata(&mut self, path: &BStr) -> R<Option<Meta>> {
        match self.dir.meta(path) {
            Ok(meta) => Ok(Some(meta)),
            Err(error) if gone(&error) => Ok(None),
            Err(_) => Err(GitReason::Unreadable),
        }
    }

    /// The open file at `path`, and its size.
    fn file(&mut self, path: &BStr) -> R<(File, u64)> {
        let file = self.dir.file(path).map_err(io_error)?;
        let file = file.ok_or(GitReason::GitChanged)?;
        let len = file.metadata().map_err(io_error)?.len();
        pause("opened");
        Ok((file, len))
    }

    /// The file at `path` as it is, which was within the limit a moment ago.
    fn bytes(&mut self, path: &BStr) -> R<Vec<u8>> {
        let (file, len) = self.file(path)?;
        if len > self.limits.file {
            return Err(GitReason::GitChanged);
        }
        let mut bytes = Vec::new();
        file.take(len + 1)
            .read_to_end(&mut bytes)
            .map_err(io_error)?;
        if bytes.len() as u64 != len {
            return Err(GitReason::GitChanged);
        }
        Ok(bytes)
    }

    /// `.gitmodules`: the file in the checkout, or else the staged one, or else HEAD's. As in gix,
    /// whose own function has no limit; a link counts as no file.
    fn modules(&mut self) -> R<Option<gix::submodule::File>> {
        let path: &BStr = ".gitmodules".into();
        let bytes = match self.metadata(path)?.filter(|meta| !meta.is_symlink()) {
            Some(meta) if !meta.is_file() || meta.len() > self.limits.file => {
                return Err(GitReason::Unreadable);
            }
            Some(_) => self.bytes(path)?,
            None => {
                let id = match self.index.entry_by_path(path) {
                    Some(entry) => entry.id,
                    None => {
                        let head = self.repo.head_tree().map_err(invalid)?;
                        match head.find_entry(".gitmodules") {
                            Some(entry) => entry.object_id(),
                            None => return Ok(None),
                        }
                    }
                };
                if self.repo.find_header(id).map_err(invalid)?.size() > self.limits.file {
                    return Err(GitReason::Unreadable);
                }
                self.repo.find_blob(id).map_err(invalid)?.take_data()
            }
        };
        let config = self.repo.config_snapshot();
        gix::submodule::File::from_bytes(&bytes, None, config.plumbing())
            .map(Some)
            .map_err(invalid)
    }

    /// What Git would store for the file at `path`, with the built-in conversions only. `kind` is
    /// what Git calls it: without `core.symlinks`, a plain file can hold a link's text.
    fn content(&mut self, path: &BStr, kind: Kind) -> R<Vec<u8>> {
        let on_disk = self.metadata(path)?.ok_or(GitReason::GitChanged)?;
        pause("read");
        if on_disk.is_symlink() != (kind == Kind::Link) && (on_disk.is_symlink() || self.symlinks) {
            return Err(GitReason::GitChanged);
        }
        if on_disk.is_symlink() {
            return self.dir.link(path).map_err(io_error);
        }
        let bytes = self.bytes(path)?;
        if kind == Kind::Link {
            return Ok(bytes);
        }
        let entry = self.attributes.at_entry(path, None).map_err(invalid)?;
        // Automatic line endings depend on the staged file. If it can't be used, there is no
        // answer: converting as if it weren't there could give another one.
        let failed = Cell::new(None);
        let mut staged = |buf: &mut Vec<u8>| {
            use gix::prelude::FindExt;
            let Some(entry) = self.index.entry_by_path(path) else {
                return Ok(None);
            };
            // Only the header first: the file can be too large to load.
            let reason = match self.repo.find_header(entry.id) {
                Ok(header) if header.size() > self.limits.file => GitReason::Unreadable,
                Ok(_) if self.repo.objects.find_blob(&entry.id, buf).is_ok() => {
                    return Ok(Some(()));
                }
                _ => GitReason::InvalidRepository,
            };
            failed.set(Some(reason));
            Ok(None)
        };
        let converted = self.pipeline.convert_to_git(
            bytes.as_slice(),
            native(path).as_path(),
            &mut |_, out| {
                entry.matching_attributes(out);
            },
            &mut staged,
        );
        // None: unchanged, or an encoding that isn't known. Then the stored bytes count.
        let converted = match converted {
            Ok(gix::filter::plumbing::pipeline::convert::ToGitOutcome::Buffer(b)) => {
                Some(b.to_vec())
            }
            _ => None,
        };
        match failed.get() {
            Some(reason) => Err(reason),
            None => Ok(converted.unwrap_or(bytes)),
        }
    }

    fn id(&self, bytes: &[u8]) -> R<gix::ObjectId> {
        gix::objs::compute_hash(self.repo.object_hash(), gix::object::Kind::Blob, bytes)
            .map_err(invalid)
    }

    /// Compare HEAD's entry at `path` with the working tree.
    fn compare(&mut self, path: &BStr, kind: Kind, id: gix::ObjectId) -> R<Option<Change>> {
        let change = |new| {
            Some(Change {
                path: path.to_owned(),
                previous: None,
                old: Some((kind, id)),
                new,
                staged: None,
                untracked: false,
            })
        };
        let Some(meta) = self.metadata(path)? else {
            return Ok(match self.left_out.get(path) {
                Some(staged) if *staged == (kind, id) => None,
                Some((kind, id)) => change(Some(*kind)).map(|change| Change {
                    staged: Some(*id),
                    ..change
                }),
                None => change(None),
            });
        };
        if kind == Kind::Repository {
            return Ok(if meta.is_symlink() {
                change(Some(Kind::Link))
            } else if !meta.is_dir() {
                change(meta.is_file().then_some(Kind::File))
            } else if self.submodule_changed(path, id)? {
                change(Some(Kind::Repository))
            } else {
                None
            });
        }
        let new = if meta.is_symlink() {
            Kind::Link
        } else if meta.is_file() {
            match kind {
                Kind::Link if !self.symlinks => Kind::Link,
                Kind::Executable | Kind::File if !self.executable_bit => kind,
                _ if meta.is_executable() => Kind::Executable,
                _ => Kind::File,
            }
        } else {
            return Ok(change(None));
        };
        let entry = self.index.entry_by_path(path);
        // As in Git, a file that is older than the index and matches its entry isn't read. One
        // from the same second is, whatever `useNsec` says: it can have been edited since.
        let second = gix::index::entry::stat::Options {
            use_nsec: false,
            ..self.stat
        };
        let known = entry.filter(|entry| {
            let now = meta.stat();
            now.matches(&entry.stat, self.stat)
                && !now.is_racy(self.index.timestamp(), second)
                && (entry.stat.size != 0 || entry.id.is_empty_blob())
        });
        let known = known.map(|entry| entry.id);
        let now = match known {
            Some(id) => id,
            None if meta.len() > self.limits.file && new != Kind::Link => {
                let (mut file, len) = self.file(path)?;
                let id = gix::objs::compute_stream_hash(
                    self.repo.object_hash(),
                    gix::object::Kind::Blob,
                    &mut file,
                    len,
                    &mut gix::progress::Discard,
                    &AtomicBool::new(false),
                )
                .map_err(|_| GitReason::GitChanged)?;
                if file.read(&mut [0]).map_err(io_error)? != 0 {
                    return Err(GitReason::GitChanged); // It grew.
                }
                id
            }
            None => {
                let bytes = self.content(path, new)?;
                self.id(&bytes)?
            }
        };
        Ok(if now == id && new == kind {
            None
        } else {
            change(Some(new))
        })
    }

    /// A submodule changed when its HEAD moved or its own working tree has changes.
    fn submodule_changed(&mut self, path: &BStr, id: gix::ObjectId) -> R<bool> {
        let mut marker = path.to_owned();
        marker.extend_from_slice(b"/.git");
        if self.metadata(marker.as_ref())?.is_none() {
            return Ok(false); // Not initialized.
        }
        if self.submodules.is_none() {
            let mut all = HashMap::new();
            if let Some(modules) = self.modules()? {
                for name in modules.names() {
                    // As in Git, a section without a path is no submodule.
                    if let Some(path) = modules.try_path(name).map_err(invalid)? {
                        let ignore = modules.ignore(name).map_err(invalid)?;
                        all.insert(path, ignore.unwrap_or_default());
                    }
                }
            }
            self.submodules = Some(all);
        }
        let ignore = self.submodules.as_ref().and_then(|all| all.get(path));
        let ignore = ignore.copied().unwrap_or_default();
        use gix::submodule::config::Ignore;
        if ignore == Ignore::All {
            return Ok(false);
        }
        pause("submodule");
        // The folder below the one that is open, not whatever the path leads to later.
        let folder = self.dir.folder(path).map_err(io_error)?;
        pause("folder");
        let mut nested = open(&self.root.join(native(path)), Some(folder))?;
        nested.limits = self.limits;
        // No commit on its branch is another state than the recorded commit, too.
        let head = nested.repo.head().map_err(invalid)?;
        if head.is_unborn() || head.id().is_none_or(|head| head != id) {
            return Ok(true);
        }
        if ignore == Ignore::Dirty {
            return Ok(false);
        }
        let changes = match changes(&nested, id) {
            // Its conflicts are its own: here it has changed.
            Err(GitReason::Conflicted) => return Ok(true),
            changes => changes?,
        };
        Ok(changes
            .iter()
            .any(|c| ignore != Ignore::Untracked || c.old.is_some() || !c.untracked))
    }
}

/// The files, links and submodules of a tree, with their paths in it.
fn files(tree: &gix::Tree<'_>) -> R<Vec<(BString, Kind, gix::ObjectId)>> {
    let mut files = Vec::new();
    for file in tree.traverse().breadthfirst.files().map_err(invalid)? {
        safe(file.filepath.as_ref())?;
        if let Some(kind) = Kind::of(file.mode) {
            files.push((file.filepath, kind, file.oid));
        }
    }
    Ok(files)
}

/// Whether a path of a tree or the index stays below the checkout. Which paths an answer can hold
/// is [`string`]'s rule.
fn safe(path: &BStr) -> R<()> {
    let bad = |part: &[u8]| matches!(part, b"" | b"." | b"..") || part.contains(&0);
    if path.split(|b| *b == b'/').any(bad) {
        return Err(GitReason::UnsupportedPath);
    }
    Ok(())
}

/// Nothing is there, or not below real folders.
fn gone(error: &std::io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(libc::ENOENT | libc::ENOTDIR | libc::ELOOP)
    )
}
/// For a file that was there when the change set was measured.
fn io_error(error: std::io::Error) -> GitReason {
    // `readlink` on something else: `EINVAL`.
    if gone(&error) || error.raw_os_error() == Some(libc::EINVAL) {
        GitReason::GitChanged
    } else {
        GitReason::Unreadable
    }
}

fn index_stamp(index: &gix::worktree::Index) -> Option<(u64, Option<std::time::SystemTime>)> {
    fs::metadata(index.path())
        .ok()
        .map(|m| (m.len(), m.modified().ok()))
}

fn changes(checkout: &Checkout, head: gix::ObjectId) -> R<Vec<Change>> {
    let repo = &checkout.repo;
    let mut tree = Tree::new(checkout)?;
    let index = tree.index.clone();
    let stamp = index_stamp(&index);
    if index.entries().iter().any(|e| e.stage_raw() != 0) {
        return Err(GitReason::Conflicted);
    }
    let head = repo.find_commit(head).map_err(invalid)?;
    let head = files(&head.tree().map_err(invalid)?)?;
    let mut seen = HashSet::new();
    let mut changes = Vec::new();
    for (path, kind, id) in head {
        changes.extend(tree.compare(path.as_ref(), kind, id)?);
        seen.insert(path);
    }
    let mut added: BTreeMap<BString, (Kind, Option<gix::ObjectId>, bool)> = BTreeMap::new();
    // Tracked files that HEAD doesn't have, also those that an ignore rule matches.
    for (entry_path, mode) in index.entries().iter().map(|e| (e.path(&index), e.mode)) {
        if seen.contains(entry_path) || mode.is_sparse() {
            continue;
        }
        let Some(meta) = tree.metadata(entry_path)? else {
            continue;
        };
        let kind = if meta.is_dir() {
            if mode.is_submodule() {
                Kind::Repository
            } else {
                continue;
            }
        } else if meta.is_symlink() {
            Kind::Link
        } else if meta.is_file() {
            if meta.is_executable() {
                Kind::Executable
            } else {
                Kind::File
            }
        } else {
            continue;
        };
        added.insert(entry_path.to_owned(), (kind, None, false));
    }
    let mut found = gix::dir::walk::delegate::Collect::default();
    let outcome = repo
        .dirwalk(
            &index,
            None::<&str>,
            &AtomicBool::new(false),
            repo.dirwalk_options()
                .map_err(invalid)?
                .symlinks_to_directories_are_ignored_like_directories(true),
            &mut found,
        )
        .map_err(invalid)?;
    if outcome.dirwalk.read_dir_errors > 0 {
        return Err(GitReason::Unreadable);
    }
    for (entry, _) in found.unorded_entries {
        use gix::dir::entry::Kind as Disk;
        let path = entry.rela_path;
        if seen.contains(&path) {
            continue;
        }
        let kind = match entry.disk_kind {
            Some(Disk::File) => {
                let executable = tree
                    .metadata(path.as_ref())?
                    .is_some_and(|m| m.is_executable());
                if executable {
                    Kind::Executable
                } else {
                    Kind::File
                }
            }
            Some(Disk::Symlink) => Kind::Link,
            Some(Disk::Repository) => Kind::Repository,
            _ => continue,
        };
        added.entry(path).or_insert((kind, None, true));
    }
    for (path, (kind, id)) in std::mem::take(&mut tree.left_out) {
        if !seen.contains(&path) && tree.metadata(path.as_ref())?.is_none() {
            added.insert(path, (kind, Some(id), false));
        }
    }
    for (path, (kind, staged, untracked)) in added {
        changes.push(Change {
            path,
            previous: None,
            old: None,
            new: Some(kind),
            staged,
            untracked,
        });
    }
    renames(&mut tree, &mut changes)?;
    changes.sort_by(|a, b| a.path.cmp(&b.path));
    if index_stamp(&index) != stamp {
        return Err(GitReason::GitChanged);
    }
    Ok(changes)
}

/// The bytes of each distinct piece of `data`, a line or 64 bytes of a longer one, by its hash.
fn pieces(data: &[u8]) -> HashMap<u64, u64> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    #[cfg(test)]
    PIECES.set(PIECES.get() + 1);
    let mut pieces = HashMap::new();
    let mut rest = data;
    while !rest.is_empty() {
        let window = &rest[..rest.len().min(64)];
        let len = window.find_byte(b'\n').map_or(window.len(), |at| at + 1);
        let mut hasher = DefaultHasher::new();
        rest[..len].hash(&mut hasher);
        *pieces.entry(hasher.finish()).or_default() += len as u64;
        rest = &rest[len..];
    }
    pieces
}
#[cfg(test)]
thread_local! {
    static PIECES: Cell<usize> = const { Cell::new(0) };
}

fn name(path: &BString) -> &[u8] {
    &path[path.rfind_byte(b'/').map_or(0, |at| at + 1)..]
}

/// Pair deleted files with added ones: equal content first, then at least half in common.
fn renames(tree: &mut Tree<'_>, changes: &mut Vec<Change>) -> R<()> {
    let plain = |kind| matches!(kind, Kind::File | Kind::Executable);
    let mut deleted: Vec<(usize, gix::ObjectId, u64)> = Vec::new();
    for (at, change) in changes.iter().enumerate() {
        if let (Some((kind, id)), None) = (change.old, change.new)
            && plain(kind)
        {
            // Only the object's header, not its content.
            let size = tree.repo.find_header(id).map_err(invalid)?.size();
            deleted.push((at, id, size));
        }
    }
    if deleted.is_empty() {
        return Ok(());
    }
    let sizes: BTreeSet<u64> = deleted.iter().map(|d| d.2).collect();
    // Added files with the ID and size of their content.
    let mut added: Vec<(usize, gix::ObjectId, u64)> = Vec::new();
    for (at, change) in changes.iter().enumerate() {
        let (None, Some(kind)) = (change.old, change.new) else {
            continue;
        };
        if !plain(kind) {
            continue;
        }
        if let Some(id) = change.staged {
            let size = tree.repo.find_header(id).map_err(invalid)?.size();
            added.push((at, id, size));
            continue;
        }
        let meta = tree.metadata(change.path.as_ref())?;
        let len = meta.ok_or(GitReason::GitChanged)?.len();
        // Read only what can match: line endings can double a size, a rename can halve it.
        if len <= tree.limits.file && sizes.range(len / 4..=len * 2 + 1).next().is_some() {
            let bytes = tree.content(change.path.as_ref(), kind)?;
            added.push((at, tree.id(&bytes)?, bytes.len() as u64));
        }
    }
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    // Equal content, first with the same name, then in path order.
    for same_name in [true, false] {
        let key = |at: usize, id| (id, same_name.then(|| name(&changes[at].path).to_owned()));
        let mut free: HashMap<_, VecDeque<usize>> = HashMap::new();
        for d in &deleted {
            free.entry(key(d.0, d.1)).or_default().push_back(d.0);
        }
        let mut done = HashSet::new();
        added.retain(|a| {
            let Some(d) = free
                .get_mut(&key(a.0, a.1))
                .and_then(|free| free.pop_front())
            else {
                return true;
            };
            done.insert(d);
            pairs.push((d, a.0));
            false
        });
        deleted.retain(|d| !done.contains(&d.0));
    }
    // Half in common needs a size between half and double: looked up in order, not pair by pair.
    let fits = |size: u64| size.div_ceil(2)..=size.saturating_mul(2);
    let sizes = |files: &[(usize, gix::ObjectId, u64)]| -> BTreeSet<u64> {
        files.iter().map(|file| file.2).collect()
    };
    // First without the files that are never compared: they are no reason to keep another one.
    let limit = tree.limits.file;
    deleted.retain(|file| (1..=limit).contains(&file.2));
    added.retain(|file| (1..=limit).contains(&file.2));
    let (old_sizes, new_sizes) = (sizes(&deleted), sizes(&added));
    deleted.retain(|file| new_sizes.range(fits(file.2)).next().is_some());
    // Without a candidate on one side, there is now none on the other either.
    added.retain(|file| old_sizes.range(fits(file.2)).next().is_some());
    if deleted.len().saturating_mul(added.len()) < tree.limits.pairs {
        let mut contents = Vec::new();
        for (at, id, size) in added {
            let change = &changes[at];
            let (path, kind) = (change.path.clone(), change.new.unwrap_or(Kind::File));
            let bytes = match change.staged {
                Some(id) => tree.repo.find_blob(id).map_err(invalid)?.take_data(),
                None => tree.content(path.as_ref(), kind)?,
            };
            if tree.id(&bytes)? != id {
                return Err(GitReason::GitChanged);
            }
            contents.push((at, size, pieces(&bytes)));
        }
        // (score, same name), best first; ties in path order.
        let mut scores = Vec::new();
        for (d, id, size) in deleted {
            let old = pieces(&tree.repo.find_blob(id).map_err(invalid)?.data);
            for (a, len, new) in contents.iter().filter(|a| fits(size).contains(&a.1)) {
                let shared = |(piece, n): (&u64, &u64)| new.get(piece).map_or(0, |m| *n.min(m));
                let score = old.iter().map(shared).sum::<u64>() * 100 / size.max(*len);
                if score >= 50 {
                    let same_name = name(&changes[d].path) == name(&changes[*a].path);
                    scores.push((std::cmp::Reverse((score, same_name)), d, *a));
                }
            }
        }
        scores.sort_unstable();
        let mut used = HashSet::new();
        for (_, d, a) in scores {
            if !used.contains(&d) && !used.contains(&a) {
                used.extend([d, a]);
                pairs.push((d, a));
            }
        }
    }
    let mut merged = HashSet::new();
    for (d, a) in pairs {
        changes[a].previous = Some(changes[d].path.clone());
        changes[a].old = changes[d].old;
        merged.insert(d);
    }
    let mut at = 0..;
    changes.retain(|_| !merged.contains(&at.next().unwrap_or_default()));
    Ok(())
}

fn string(path: &BStr) -> R<String> {
    let path = path.to_str().map_err(|_| GitReason::UnsupportedPath)?;
    validate_path(path).map_err(|_| GitReason::UnsupportedPath)?;
    Ok(path.to_owned())
}
fn text(bytes: &[u8]) -> R<String> {
    String::from_utf8(bytes.to_vec()).map_err(|_| GitReason::UnsupportedPath)
}

fn file_diff(checkout: &Checkout, change: &Change, public: GitChange) -> R<GitFileDiff> {
    let repo = &checkout.repo;
    let mut tree = Tree::new(checkout)?;
    let nontext = change.new == Some(Kind::Repository)
        || change.old.is_some_and(|(kind, _)| kind == Kind::Repository);
    let mut result = GitFileDiff {
        path: public.path,
        previous_path: public.previous_path,
        status: public.status,
        binary: nontext,
        hunks: Vec::new(),
    };
    if nontext {
        return Ok(result);
    }
    let link = |kind| kind == Kind::Link;
    if let (Some((old, _)), Some(new)) = (change.old, change.new)
        && link(old) != link(new)
    {
        return Ok(result); // A link became a file, or the reverse.
    }
    let object =
        |id: gix::ObjectId| -> R<u64> { Ok(repo.find_header(id).map_err(invalid)?.size()) };
    let new_size = match (change.new, change.staged) {
        (Some(_), Some(id)) => object(id)?,
        (Some(_), None) => {
            let meta = tree.metadata(change.path.as_ref())?;
            meta.ok_or(GitReason::GitChanged)?.len()
        }
        (None, _) => 0,
    };
    let old_size = change.old.map_or(Ok(0), |(_, id)| object(id))?;
    if old_size.max(new_size) > tree.limits.file {
        result.binary = true;
        return Ok(result);
    }
    let load =
        |id: gix::ObjectId| -> R<Vec<u8>> { Ok(repo.find_blob(id).map_err(invalid)?.take_data()) };
    let old = change.old.map_or(Ok(Vec::new()), |(_, id)| load(id))?;
    let new = match (change.new, change.staged) {
        (Some(_), Some(id)) => load(id)?,
        (Some(kind), None) => tree.content(change.path.as_ref(), kind)?,
        (None, _) => Vec::new(),
    };
    if old == new {
        return Ok(result); // Only the mode or the name changed.
    }
    // The `diff` attribute can declare a file text or binary. A named driver is ignored.
    let mut out = tree.attributes.selected_attribute_matches(["diff"]);
    let state = tree
        .attributes
        .at_entry(change.path.as_bstr(), None)
        .map_err(invalid)?;
    state.matching_attributes(&mut out);
    let declared = out.iter_selected().next().map(|m| m.assignment.state);
    let nul = |data: &[u8]| data[..data.len().min(8000)].contains(&0);
    result.binary = match declared {
        Some(gix::attrs::StateRef::Unset) => true,
        Some(gix::attrs::StateRef::Set) => false,
        _ => nul(&old) || nul(&new),
    };
    if !result.binary {
        result.hunks = hunks(&old, &new)?;
    }
    Ok(result)
}

fn hunks(old: &[u8], new: &[u8]) -> R<Vec<GitHunk>> {
    let old: Vec<&[u8]> = old.lines_with_terminator().collect();
    let new: Vec<&[u8]> = new.lines_with_terminator().collect();
    let ops = similar::capture_diff_slices_deadline(
        similar::Algorithm::Myers,
        &old,
        &new,
        // Two large files with little in common: then a coarser diff, not none.
        Some(std::time::Instant::now() + std::time::Duration::from_secs(1)),
    );
    let mut hunks = Vec::new();
    let mut size = 0usize;
    for group in similar::group_diff_ops(ops, 3) {
        let (Some(first), Some(last)) = (group.first(), group.last()) else {
            continue;
        };
        let (from, to) = (first.old_range().start, last.old_range().end);
        let (new_from, new_to) = (first.new_range().start, last.new_range().end);
        let mut lines = Vec::new();
        let mut push = |kind, line: &[u8]| -> R<()> {
            size = size.saturating_add(line.len()).saturating_add(32);
            if size > RESPONSE_LIMIT {
                return Err(GitReason::ResponseTooLarge);
            }
            lines.push(GitLine {
                kind,
                text: text(line)?,
            });
            Ok(())
        };
        for op in &group {
            if op.tag() == similar::DiffTag::Equal {
                for line in &old[op.old_range()] {
                    push(GitLineKind::Context, line)?;
                }
                continue;
            }
            for line in &old[op.old_range()] {
                push(GitLineKind::Deleted, line)?;
            }
            for line in &new[op.new_range()] {
                push(GitLineKind::Added, line)?;
            }
        }
        let start = |from: usize, count: usize| (from + usize::from(count > 0)) as u32;
        let (old_lines, new_lines) = (to - from, new_to - new_from);
        let (old_start, new_start) = (start(from, old_lines), start(new_from, new_lines));
        let range = |start: u32, count: usize| match count {
            1 => start.to_string(),
            _ => format!("{start},{count}"),
        };
        // The nearest line above that looks like the start of a definition, as in Git.
        let section = old[..from].iter().rev().find_map(|line| {
            let first = *line.first()?;
            (first.is_ascii_alphabetic() || first == b'_' || first == b'$').then(|| {
                let line = line.trim_end();
                String::from_utf8_lossy(&line[..line.len().min(80)])
                    .trim_end_matches('\u{fffd}')
                    .to_owned()
            })
        });
        let section = section.map(|s| format!(" {s}")).unwrap_or_default();
        hunks.push(GitHunk {
            old_start,
            old_lines: old_lines as u32,
            new_start,
            new_lines: new_lines as u32,
            header: format!(
                "@@ -{} +{} @@{section}\n",
                range(old_start, old_lines),
                range(new_start, new_lines)
            ),
            lines,
        });
    }
    Ok(hunks)
}

pub(super) fn measure(root: &Path, mode: &str, requested: Option<&str>) -> R<WorkerResponse> {
    let checkout = open(root, None)?;
    let (id, head) = head_summary(&checkout.repo)?;
    let response = if mode == "head" {
        WorkerResponse::Head(Ok(head.clone()))
    } else {
        match measure_changes(&checkout, id, &head, mode, requested) {
            Ok(response) => response,
            Err(reason) if mode == "summary" => WorkerResponse::Summary(
                head.clone()
                    .with_working_tree(GitWorkingTree::Unavailable { reason }),
            ),
            Err(reason) => return Err(reason),
        }
    };
    if head_summary(&checkout.repo)?.1 != head {
        return Err(GitReason::GitChanged);
    }
    Ok(response)
}

fn measure_changes(
    checkout: &Checkout,
    id: gix::ObjectId,
    head: &HeadSummary,
    mode: &str,
    requested: Option<&str>,
) -> R<WorkerResponse> {
    let found = changes(checkout, id)?;
    let mut list = Vec::new();
    for change in &found {
        let previous = change.previous.as_ref().map(|path| string(path.as_ref()));
        list.push(GitChange {
            path: string(change.path.as_ref())?,
            previous_path: previous.transpose()?,
            status: change.status(),
        });
    }
    let git = head.clone().with_working_tree(GitWorkingTree::Available {
        changed_files: found.len(),
    });
    let wanted = |change: &GitChange| {
        requested.is_some_and(|path| {
            path == change.path || change.previous_path.as_deref() == Some(path)
        })
    };
    Ok(match mode {
        "summary" => WorkerResponse::Summary(git),
        "diff" => WorkerResponse::Diff(match list.iter().position(wanted) {
            Some(at) => Ok(GitDiff {
                git,
                file: Some(file_diff(checkout, &found[at], list[at].clone())?),
            }),
            None => Err(GitRequestError::NotFound),
        }),
        _ => WorkerResponse::Status(GitStatus {
            git,
            changes: Some(list),
        }),
    })
}

/// Whether Git tracks a file of the checkout at `root`, by its real path. `None` if the
/// repository can't be read.
pub(crate) fn tracked(root: &Path) -> Option<impl Fn(&Path) -> bool> {
    use std::os::unix::ffi::OsStrExt;
    let repo = open(root, None).ok()?.repo;
    let index = repo.index_or_empty().ok()?;
    let workdir = repo.workdir()?.canonicalize().ok()?;
    Some(move |file: &Path| {
        file.strip_prefix(&workdir).is_ok_and(|path| {
            index
                .entry_by_path(path.as_os_str().as_bytes().into())
                .is_some()
        })
    })
}
