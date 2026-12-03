//! Reading and writing client configuration files (#1378).
//!
//! Reads are bounded and refuse what a rename would break: a hard-linked file (a rename would
//! split it), a file that isn't a regular file, and in project scope a path that resolves
//! outside the checkout. A symlinked target is resolved first, so `CLAUDE.md -> AGENTS.md` is
//! one file, written once, and the rename lands on the resolved file, keeping the link.
//!
//! Writes are atomic per file: a temporary file in the target's directory, fsynced, then
//! renamed onto the target with the target's mode, then the directory fsynced. Just before
//! each rename the target is read again; if it changed since planning (a client saved its own
//! settings meanwhile), applying stops with `config_changed`, keeping the files already
//! written. Files are not atomic as a set; a rerun converges.
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

/// The largest client file the installer reads.
pub const MAX_FILE_BYTES: u64 = 1 << 20;
/// The typed refusal of a file the installer will not edit.
pub const FILE_REFUSED: &str = "file_refused";
/// The typed failure of a file that changed between planning and writing.
pub const CONFIG_CHANGED: &str = "config_changed";

/// `path` with its symlinks resolved. A missing file resolves through its nearest existing
/// ancestor, so a file install creates has a real path too.
pub fn resolve(path: &Path) -> Result<PathBuf, String> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => std::fs::canonicalize(path).map_err(|_| {
            format!(
                "{FILE_REFUSED}: {} is a symlink that does not resolve",
                path.display()
            )
        }),
        Ok(_) => std::fs::canonicalize(path)
            .map_err(|error| format!("{FILE_REFUSED}: {}: {error}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let mut missing = Vec::new();
            let mut ancestor = path;
            loop {
                let Some(parent) = ancestor.parent() else {
                    return Err(format!(
                        "{FILE_REFUSED}: {} has no existing ancestor",
                        path.display()
                    ));
                };
                missing.push(ancestor.file_name().map(PathBuf::from).unwrap_or_default());
                ancestor = parent;
                if std::fs::symlink_metadata(ancestor).is_ok() {
                    break;
                }
            }
            let mut real = std::fs::canonicalize(ancestor)
                .map_err(|error| format!("{FILE_REFUSED}: {}: {error}", ancestor.display()))?;
            for part in missing.iter().rev() {
                real.push(part);
            }
            Ok(real)
        }
        Err(error) => Err(format!("{FILE_REFUSED}: {}: {error}", path.display())),
    }
}

/// A file's bytes and mode as planned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub bytes: Vec<u8>,
    pub mode: u32,
}

/// Read the resolved file `real`, bounded. `None` when it does not exist.
pub fn read(real: &Path) -> Result<Option<Snapshot>, String> {
    let meta = match std::fs::symlink_metadata(real) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("{FILE_REFUSED}: {}: {error}", real.display())),
    };
    if !meta.file_type().is_file() {
        return Err(format!(
            "{FILE_REFUSED}: {} is not a regular file",
            real.display()
        ));
    }
    if meta.nlink() > 1 {
        return Err(format!(
            "{FILE_REFUSED}: {} is hard-linked; replacing it would split the link",
            real.display()
        ));
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err(format!(
            "{FILE_REFUSED}: {} is larger than {MAX_FILE_BYTES} bytes",
            real.display()
        ));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(real)
        .and_then(|file| file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|error| format!("{FILE_REFUSED}: {}: {error}", real.display()))?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(format!(
            "{FILE_REFUSED}: {} is larger than {MAX_FILE_BYTES} bytes",
            real.display()
        ));
    }
    Ok(Some(Snapshot {
        bytes,
        mode: meta.permissions().mode() & 0o7777,
    }))
}

/// Whether `path` lies under `root` (both resolved).
pub fn inside(path: &Path, root: &Path) -> bool {
    path.starts_with(root)
        && !path
            .components()
            .any(|component| matches!(component, Component::ParentDir))
}

/// One planned file change, ready to apply.
#[derive(Clone, Debug)]
pub struct Change {
    /// The path as the client names it.
    pub path: PathBuf,
    /// The resolved file that is written.
    pub real: PathBuf,
    /// The file as planned; `None` when it did not exist.
    pub before: Option<Snapshot>,
    /// The new bytes; `None` deletes the file.
    pub after: Option<Vec<u8>>,
    /// The checkout a project-scope change must stay inside.
    pub confine: Option<PathBuf>,
}

/// The mode a file install creates gets.
const NEW_FILE_MODE: u32 = 0o644;

fn unchanged(change: &Change) -> Result<(), String> {
    let now = read(&change.real)?;
    let same = match (&now, &change.before) {
        (None, None) => true,
        (Some(now), Some(before)) => now.bytes == before.bytes,
        _ => false,
    };
    if same {
        Ok(())
    } else {
        Err(format!(
            "{CONFIG_CHANGED}: {} changed since the plan was made; rerun to plan again",
            change.path.display()
        ))
    }
}

/// The named path still resolves to the planned file, inside the checkout for a project
/// change. Checked again at apply time because the checkout may change while the user reads
/// the preview, for example a directory replaced by `git checkout`. Hostile replacement by
/// the same user is outside the threat model (T00).
fn still_planned(change: &Change) -> Result<(), String> {
    let now = resolve(&change.path)?;
    let confined = change
        .confine
        .as_deref()
        .is_none_or(|checkout| inside(&now, checkout));
    if now == change.real && confined {
        Ok(())
    } else {
        Err(format!(
            "{CONFIG_CHANGED}: {} no longer resolves to the planned file {}; rerun to plan again",
            change.path.display(),
            change.real.display()
        ))
    }
}

fn sync_dir(dir: &Path) -> Result<(), String> {
    std::fs::File::open(dir)
        .and_then(|dir| dir.sync_all())
        .map_err(|error| format!("{}: {error}", dir.display()))
}

/// Apply one change atomically. Before anything is created, after the directory is made and
/// again before the rename, the path must still resolve to the planned file inside the
/// checkout. `before_commit` runs just before the final checks, so a test can change the
/// file there.
pub fn apply(change: &Change, before_commit: &mut dyn FnMut(&Path)) -> Result<(), String> {
    let dir = change
        .real
        .parent()
        .ok_or_else(|| format!("{FILE_REFUSED}: {} has no directory", change.real.display()))?;
    still_planned(change)?;
    match &change.after {
        Some(bytes) => {
            std::fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
            still_planned(change)?;
            let mut temp = tempfile::Builder::new()
                .prefix(".trellis-install-")
                .tempfile_in(dir)
                .map_err(|error| format!("{}: {error}", dir.display()))?;
            let mode = change
                .before
                .as_ref()
                .map_or(NEW_FILE_MODE, |before| before.mode);
            temp.as_file()
                .set_permissions(std::fs::Permissions::from_mode(mode))
                .and_then(|()| temp.write_all(bytes))
                .and_then(|()| temp.as_file().sync_all())
                .map_err(|error| format!("{}: {error}", change.real.display()))?;
            before_commit(&change.real);
            still_planned(change)?;
            unchanged(change)?;
            temp.persist(&change.real)
                .map_err(|error| format!("{}: {}", change.real.display(), error.error))?;
        }
        None => {
            before_commit(&change.real);
            still_planned(change)?;
            unchanged(change)?;
            std::fs::remove_file(&change.real)
                .map_err(|error| format!("{}: {error}", change.real.display()))?;
        }
    }
    sync_dir(dir)
}
