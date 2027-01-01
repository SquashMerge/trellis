//! Read-only, descriptor-relative directory metadata and bounded regular-file reads.
use serde::Serialize;
use std::{
    io,
    path::{Path, PathBuf},
};

pub const SCAN_LIMIT: usize = 10_000;
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub name: String,
    pub path: String,
    pub kind: &'static str,
    pub indexed_path: Option<String>,
    pub method_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unindexed_reason: Option<String>,
}
pub fn valid_path(path: &str) -> bool {
    path.len() <= 8192
        && !path.contains(['\0', '\\', ':'])
        && (path.is_empty()
            || path
                .split('/')
                .all(|p| !p.is_empty() && p != "." && p != ".."))
}

/// The directory handle pins the configured root; client paths never select a root.
pub struct SourceDir {
    pub root: PathBuf,
    #[cfg(unix)]
    directory: std::fs::File,
}
impl SourceDir {
    pub fn open(root: &Path) -> io::Result<Self> {
        let root = root.canonicalize()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            let directory = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
                .open(&root)?;
            Ok(Self { root, directory })
        }
        #[cfg(not(unix))]
        {
            let _ = root;
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "secure directory browsing requires Unix",
            ))
        }
    }
    /// Read one regular UTF-8 file beneath the pinned root, without following symlinks.
    /// The bound applies before allocation and during reading, including concurrent growth.
    pub fn read_file(&self, path: &str) -> io::Result<String> {
        const MAX_BYTES: u64 = 2 * 1024 * 1024;
        if path.is_empty() || !valid_path(path) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid file path",
            ));
        }
        #[cfg(unix)]
        {
            use std::{
                ffi::CString,
                io::Read,
                os::fd::{AsRawFd, FromRawFd, OwnedFd},
            };
            let components: Vec<_> = path.split('/').collect();
            let mut directory = None::<OwnedFd>;
            for component in &components[..components.len() - 1] {
                let name = CString::new(*component).unwrap();
                let parent = directory
                    .as_ref()
                    .map_or(self.directory.as_raw_fd(), AsRawFd::as_raw_fd);
                let fd = unsafe {
                    libc::openat(
                        parent,
                        name.as_ptr(),
                        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                    )
                };
                if fd < 0 {
                    return Err(io::Error::last_os_error());
                }
                directory = Some(unsafe { OwnedFd::from_raw_fd(fd) });
            }
            let name = CString::new(*components.last().unwrap()).unwrap();
            let parent = directory
                .as_ref()
                .map_or(self.directory.as_raw_fd(), AsRawFd::as_raw_fd);
            // NONBLOCK prevents a malicious FIFO from hanging before the regular-file check.
            let fd = unsafe {
                libc::openat(
                    parent,
                    name.as_ptr(),
                    libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
                )
            };
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            let file = unsafe { std::fs::File::from_raw_fd(fd) };
            let metadata = file.metadata()?;
            if !metadata.is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "not a regular file",
                ));
            }
            if metadata.len() > MAX_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::FileTooLarge,
                    "file exceeds limit",
                ));
            }
            let mut bytes = Vec::new();
            file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
            if bytes.len() as u64 > MAX_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::FileTooLarge,
                    "file exceeds limit",
                ));
            }
            String::from_utf8(bytes)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "file is not UTF-8"))
        }
        #[cfg(not(unix))]
        {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "secure file reads require Unix",
            ))
        }
    }
    pub fn list(
        &self,
        path: &str,
        offset: usize,
        limit: usize,
    ) -> io::Result<(Vec<Entry>, Option<usize>, bool)> {
        if !valid_path(path) || !(1..=200).contains(&limit) || offset > SCAN_LIMIT {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid directory path or pagination",
            ));
        }
        #[cfg(unix)]
        {
            self.list_unix(path, offset, limit)
        }
        #[cfg(not(unix))]
        {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "secure directory browsing requires Unix",
            ))
        }
    }
    #[cfg(unix)]
    fn list_unix(
        &self,
        path: &str,
        offset: usize,
        limit: usize,
    ) -> io::Result<(Vec<Entry>, Option<usize>, bool)> {
        // Opening "." gives each request its own directory offset (dup would share it).
        let mut folder = OpenFolder::below(&self.directory, c".")?;
        for component in path.split('/').filter(|s| !s.is_empty()) {
            folder = folder.child(component)?;
        }
        let mut entries = Vec::new();
        let mut scanned = 0;
        let mut truncated = false;
        while let Some((raw_name, _)) = folder.next_entry()? {
            if scanned == SCAN_LIMIT {
                truncated = true;
                break;
            }
            scanned += 1;
            // Lossy names can alias another entry. Report truncation rather than invent paths.
            let Ok(name) = raw_name.to_str() else {
                truncated = true;
                continue;
            };
            if !valid_path(name) {
                truncated = true;
                continue;
            }
            let kind = match folder.kind(&raw_name)? {
                Kind::Folder => "directory",
                Kind::File => "file",
                Kind::Link => "symlink",
                Kind::Other => "other",
            };
            entries.push(Entry {
                name: name.into(),
                path: if path.is_empty() {
                    name.into()
                } else {
                    format!("{path}/{name}")
                },
                kind,
                indexed_path: None,
                method_count: None,
                unindexed_reason: None,
            });
        }
        entries.sort_by(|a, b| {
            (a.kind != "directory", &a.name).cmp(&(b.kind != "directory", &b.name))
        });
        let next = (offset.saturating_add(limit) < entries.len()).then_some(offset + limit);
        Ok((
            entries.into_iter().skip(offset).take(limit).collect(),
            next,
            truncated,
        ))
    }
}

/// What a folder's entry is, never what a link there leads to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Folder,
    File,
    Link,
    Other,
}

/// An open folder, whose names can be read once. It is opened from its parent without
/// following a link, so an entry replaced meanwhile never leads elsewhere.
#[cfg(unix)]
pub(crate) struct OpenFolder(*mut libc::DIR);

#[cfg(unix)]
impl Drop for OpenFolder {
    fn drop(&mut self) {
        // SAFETY: the stream is open, and closed only here.
        unsafe {
            libc::closedir(self.0);
        }
    }
}

#[cfg(unix)]
impl OpenFolder {
    /// The folder at the absolute `path`.
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        use std::os::unix::fs::OpenOptionsExt;
        let folder = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path)?;
        Self::from_fd(folder.into())
    }

    pub(crate) fn child(&self, name: &str) -> io::Result<Self> {
        Self::below(self, &std::ffi::CString::new(name)?)
    }

    fn below(parent: &impl std::os::fd::AsRawFd, name: &std::ffi::CStr) -> io::Result<Self> {
        use std::os::fd::FromRawFd;
        // SAFETY: `parent` is open and `name` ends with a zero byte.
        let fd = unsafe {
            libc::openat(
                parent.as_raw_fd(),
                name.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the descriptor is new, and nothing else owns it.
        Self::from_fd(unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) })
    }

    fn from_fd(fd: std::os::fd::OwnedFd) -> io::Result<Self> {
        use std::os::fd::{AsRawFd, IntoRawFd};
        // SAFETY: the descriptor is open; the stream owns it once there is one.
        let stream = unsafe { libc::fdopendir(fd.as_raw_fd()) };
        if stream.is_null() {
            return Err(io::Error::last_os_error());
        }
        let _ = fd.into_raw_fd();
        Ok(Self(stream))
    }

    pub(crate) fn metadata(&self) -> io::Result<std::fs::Metadata> {
        use std::os::fd::{AsRawFd, FromRawFd};
        // SAFETY: the stream keeps the descriptor, so the file isn't dropped.
        let folder =
            std::mem::ManuallyDrop::new(unsafe { std::fs::File::from_raw_fd(self.as_raw_fd()) });
        folder.metadata()
    }

    /// The next entry but `.` and `..`, with its kind if the folder itself says it.
    pub(crate) fn next_entry(&mut self) -> io::Result<Option<(std::ffi::CString, Option<Kind>)>> {
        loop {
            // readdir uses errno to distinguish EOF from failure.
            #[cfg(target_os = "macos")]
            unsafe {
                *libc::__error() = 0;
            }
            #[cfg(target_os = "linux")]
            unsafe {
                *libc::__errno_location() = 0;
            }
            // SAFETY: the stream is open.
            let raw = unsafe { libc::readdir(self.0) };
            if raw.is_null() {
                let error = io::Error::last_os_error();
                return match error.raw_os_error().unwrap_or(0) {
                    0 => Ok(None),
                    _ => Err(error),
                };
            }
            // SAFETY: the entry is valid until the next read, and its name ends with a zero.
            let (name, kind) = unsafe {
                (
                    std::ffi::CStr::from_ptr((*raw).d_name.as_ptr()),
                    (*raw).d_type,
                )
            };
            if matches!(name.to_bytes(), b"." | b"..") {
                continue;
            }
            let kind = match kind {
                libc::DT_DIR => Some(Kind::Folder),
                libc::DT_REG => Some(Kind::File),
                libc::DT_LNK => Some(Kind::Link),
                libc::DT_UNKNOWN => None,
                _ => Some(Kind::Other),
            };
            return Ok(Some((name.to_owned(), kind)));
        }
    }

    /// The kind of the entry `name`.
    pub(crate) fn kind(&self, name: &std::ffi::CStr) -> io::Result<Kind> {
        use std::os::fd::AsRawFd;
        let mut metadata = std::mem::MaybeUninit::<libc::stat>::uninit();
        // SAFETY: the folder is open, `name` ends with a zero byte, and `metadata` has room.
        if unsafe {
            libc::fstatat(
                self.as_raw_fd(),
                name.as_ptr(),
                metadata.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        } != 0
        {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the call above succeeded, so it has filled `metadata`.
        Ok(
            match unsafe { metadata.assume_init() }.st_mode & libc::S_IFMT {
                libc::S_IFDIR => Kind::Folder,
                libc::S_IFREG => Kind::File,
                libc::S_IFLNK => Kind::Link,
                _ => Kind::Other,
            },
        )
    }
}

#[cfg(unix)]
impl std::os::fd::AsRawFd for OpenFolder {
    fn as_raw_fd(&self) -> std::os::fd::RawFd {
        // SAFETY: the stream is open.
        unsafe { libc::dirfd(self.0) }
    }
}
