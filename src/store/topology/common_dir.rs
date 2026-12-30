//! #2082: an ordinary checkout's Git common directory, read from its files as Git reads it. A
//! check of one runs for every question, and starting `git` for each costs far more.
use std::{
    ffi::CString,
    fs,
    io::{self, Read},
    os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
};

/// The longest `commondir` or `.git` file read here; Git writes far shorter ones.
const POINTER_BYTES: usize = 4096;
/// Git decides on this much of `HEAD`, whatever follows.
const HEAD_BYTES: usize = 255;

/// The canonical common directory of the checkout at `root`, as `git rev-parse --git-common-dir`
/// names it for the user `user`, or `None` where only Git can say, or refuse: another owner
/// (`safe.directory`), a `.git` that isn't a whole Git directory, for which Git looks further up,
/// or anything unusual. It doesn't read the configuration, which never moves the directory.
/// `is_set` says whether an environment variable is.
pub(super) fn read(root: &Path, user: u32, is_set: impl Fn(&str) -> bool) -> Option<PathBuf> {
    // Git then looks for the objects there. The lookup through Git removes the variables that name
    // the directory itself.
    if is_set("GIT_OBJECT_DIRECTORY") {
        return None;
    }
    let git = super::resolve_git_dir(root).ok()??;
    let owned = |path: &Path| fs::symlink_metadata(path).is_ok_and(|m| m.uid() == user);
    if !(owned(root) && owned(&root.join(".git")) && owned(&git) && head(&git.join("HEAD"))) {
        return None;
    }
    let entry = root.join(".git");
    if !entry.is_dir() {
        // `git` is the pointer with each `..` taken from its text; Git follows a link before it.
        let text = start_of_file(&entry, POINTER_BYTES).ok()?;
        let text = std::str::from_utf8(text.strip_prefix(b"gitdir: ")?).ok()?;
        let followed = root.join(text.trim_end_matches(['\r', '\n']));
        if fs::canonicalize(followed).ok()? != fs::canonicalize(&git).ok()? {
            return None;
        }
    }
    let pointer = git.join("commondir");
    let common = match fs::symlink_metadata(&pointer) {
        Ok(_) => {
            let text = start_of_file(&pointer, POINTER_BYTES + 1).ok()?;
            if text.len() > POINTER_BYTES {
                return None;
            }
            let end = text.iter().rposition(|byte| !b"\r\n".contains(byte))? + 1;
            git.join(std::str::from_utf8(&text[..end]).ok()?)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => git,
        Err(_) => return None,
    };
    let common = fs::canonicalize(common).ok()?;
    // A line break in the path is an error of the lookup through Git.
    let named = common
        .to_str()
        .is_some_and(|path| !path.contains(['\r', '\n']));
    (named && searchable(&common.join("objects")) && searchable(&common.join("refs")))
        .then_some(common)
}

/// Whether Git takes the file as a `HEAD`: a link or a reference to something in `refs/`, or a
/// commit's hash.
fn head(path: &Path) -> bool {
    if let Ok(target) = fs::read_link(path) {
        return target.as_os_str().as_bytes().starts_with(b"refs/");
    }
    let Ok(text) = start_of_file(path, HEAD_BYTES) else {
        return false;
    };
    match text.strip_prefix(b"ref:") {
        Some(name) => name
            .iter()
            .position(|byte| !b" \t\r\n".contains(byte))
            .is_some_and(|start| name[start..].starts_with(b"refs/")),
        None => text.len() >= 40 && text[..40].iter().all(u8::is_ascii_hexdigit),
    }
}

/// At most the first `most` bytes of a regular file. It never waits, as opening a pipe would.
fn start_of_file(path: &Path, most: usize) -> io::Result<Vec<u8>> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = Vec::new();
    file.take(most as u64).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Whether the user can search the directory, as `access(2)` says.
fn searchable(path: &Path) -> bool {
    let Ok(name) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `name` is a NUL-terminated C string that outlives the call.
    path.is_dir() && unsafe { libc::access(name.as_ptr(), libc::X_OK) == 0 }
}

#[cfg(test)]
mod tests;
