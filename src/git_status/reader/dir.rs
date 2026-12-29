//! Reads below one folder that never follow a symbolic link: the pattern of `source_dir.rs`, for
//! bytes, metadata and links. A path is from a tree or the index and has been checked.
use std::ffi::CString;
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

pub struct Dir {
    root: File,
    /// The folder of the last read: files come folder by folder.
    last: Option<(Vec<u8>, File)>,
}
pub struct Meta(libc::stat);

const FOLDER: i32 = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;

fn at(folder: &File, name: &[u8], flags: i32) -> io::Result<File> {
    let name = CString::new(name)?;
    let fd = unsafe { libc::openat(folder.as_raw_fd(), name.as_ptr(), flags) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

/// The folder at `path`, which can lead there through symbolic links.
pub fn root(path: &Path) -> io::Result<File> {
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FOLDER)
        .open(path.canonicalize()?)
}

impl Dir {
    pub fn new(root: File) -> Self {
        Self { root, last: None }
    }

    /// The folder that holds `path`, and the last part of `path`.
    fn parent<'p>(&mut self, path: &'p [u8]) -> io::Result<(&File, &'p [u8])> {
        let cut = path.iter().rposition(|b| *b == b'/');
        let (folder, name) = cut.map_or((&path[..0], path), |at| (&path[..at], &path[at + 1..]));
        if folder.is_empty() {
            return Ok((&self.root, name));
        }
        if self.last.as_ref().is_none_or(|(last, _)| last != folder) {
            let mut open = None;
            for part in folder.split(|b| *b == b'/') {
                open = Some(at(open.as_ref().unwrap_or(&self.root), part, FOLDER)?);
            }
            self.last = open.map(|open| (folder.to_vec(), open));
        }
        Ok((
            self.last.as_ref().map_or(&self.root, |(_, open)| open),
            name,
        ))
    }

    pub fn meta(&mut self, path: &[u8]) -> io::Result<Meta> {
        let (folder, name) = self.parent(path)?;
        let name = CString::new(name)?;
        let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
        let flags = libc::AT_SYMLINK_NOFOLLOW;
        let done =
            unsafe { libc::fstatat(folder.as_raw_fd(), name.as_ptr(), stat.as_mut_ptr(), flags) };
        if done != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Meta(unsafe { stat.assume_init() }))
    }

    pub fn folder(&mut self, path: &[u8]) -> io::Result<File> {
        let (parent, name) = self.parent(path)?;
        at(parent, name, FOLDER)
    }

    /// A regular file, or `None` if there is something else now.
    pub fn file(&mut self, path: &[u8]) -> io::Result<Option<File>> {
        let (folder, name) = self.parent(path)?;
        // A FIFO must not block before its type is known.
        let flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK;
        let file = at(folder, name, flags)?;
        Ok(file.metadata()?.is_file().then_some(file))
    }

    pub fn link(&mut self, path: &[u8]) -> io::Result<Vec<u8>> {
        let (folder, name) = self.parent(path)?;
        let name = CString::new(name)?;
        let mut target = vec![0u8; libc::PATH_MAX as usize + 1];
        let len = unsafe {
            libc::readlinkat(
                folder.as_raw_fd(),
                name.as_ptr(),
                target.as_mut_ptr().cast(),
                target.len(),
            )
        };
        let len = usize::try_from(len).map_err(|_| io::Error::last_os_error())?;
        target.truncate(len);
        Ok(target)
    }
}

impl Meta {
    fn is(&self, kind: libc::mode_t) -> bool {
        self.0.st_mode & libc::S_IFMT == kind
    }
    pub fn is_dir(&self) -> bool {
        self.is(libc::S_IFDIR)
    }
    pub fn is_file(&self) -> bool {
        self.is(libc::S_IFREG)
    }
    pub fn is_symlink(&self) -> bool {
        self.is(libc::S_IFLNK)
    }
    pub fn is_executable(&self) -> bool {
        self.0.st_mode & libc::S_IXUSR != 0
    }
    pub fn len(&self) -> u64 {
        self.0.st_size as u64
    }
    pub fn stat(&self) -> gix::index::entry::Stat {
        let time = |secs, nsecs| gix::index::entry::stat::Time {
            secs: secs as u32,
            nsecs: nsecs as u32,
        };
        gix::index::entry::Stat {
            mtime: time(self.0.st_mtime, self.0.st_mtime_nsec),
            ctime: time(self.0.st_ctime, self.0.st_ctime_nsec),
            dev: self.0.st_dev as u32,
            ino: self.0.st_ino as u32,
            uid: self.0.st_uid,
            gid: self.0.st_gid,
            size: self.0.st_size as u32,
        }
    }
}
