//! Read-only Git measurements. Synchronous library reads run only in a bounded
//! instance of our own executable, not in the daemon's async executor.
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsString,
    io::{self, Write},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::AsyncReadExt,
    process::{Child, Command},
};

mod reader;
pub(crate) use reader::tracked;

pub const READ_DEADLINE: Duration = Duration::from_secs(5);
pub const RESPONSE_LIMIT: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitReason {
    NotRepository,
    Unreadable,
    InvalidRepository,
    UnbornHead,
    TrackingUnavailable,
    Conflicted,
    UnsupportedPath,
    DeadlineExceeded,
    ResponseTooLarge,
    GitChanged,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum GitSummary {
    Available {
        head: GitHead,
        upstream: Option<GitUpstream>,
        #[serde(rename = "workingTree")]
        working_tree: GitWorkingTree,
    },
    Unavailable {
        reason: GitReason,
    },
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum GitWorkingTree {
    Available {
        #[serde(rename = "changedFiles")]
        changed_files: usize,
    },
    Unavailable {
        reason: GitReason,
    },
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitHead {
    pub kind: GitHeadKind,
    pub name: Option<String>,
    pub commit: String,
    pub short_commit: String,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GitHeadKind {
    Branch,
    Detached,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitUpstream {
    pub name: String,
    pub ahead: usize,
    pub behind: usize,
    pub basis: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitStatus {
    pub git: GitSummary,
    pub changes: Option<Vec<GitChange>>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GitChangeKind {
    Modified,
    Added,
    Deleted,
    Renamed,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitChange {
    pub path: String,
    pub previous_path: Option<String>,
    pub status: GitChangeKind,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitDiff {
    pub git: GitSummary,
    pub file: Option<GitFileDiff>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitFileDiff {
    pub path: String,
    pub previous_path: Option<String>,
    pub status: GitChangeKind,
    pub binary: bool,
    pub hunks: Vec<GitHunk>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitHunk {
    pub old_start: u32,
    pub old_lines: u32,
    pub new_start: u32,
    pub new_lines: u32,
    pub header: String,
    pub lines: Vec<GitLine>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitLine {
    pub kind: GitLineKind,
    pub text: String,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GitLineKind {
    Context,
    Added,
    Deleted,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitRequestError {
    InvalidPath,
    NotFound,
}

pub fn validate_path(path: &str) -> Result<(), GitRequestError> {
    if path.is_empty()
        || path.contains(['\0', '\\'])
        || path.starts_with('/')
        || path
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
        || path
            .split('/')
            .next()
            .is_some_and(|part| part.contains(':'))
    {
        return Err(GitRequestError::InvalidPath);
    }
    Ok(())
}
fn unavailable(reason: GitReason) -> GitSummary {
    GitSummary::Unavailable { reason }
}

/// The trusted Trellis executable used to isolate library reads. This is not a
/// command supplied by the repository; callers can provide the installed binary.
#[derive(Debug, Clone)]
pub struct GitReader {
    executable: PathBuf,
    /// The user's `HOME` and `XDG_CONFIG_HOME`, the only variables the cleared child
    /// environment keeps, so the reader finds the global config and excludes file
    /// (`core.excludesFile`, by default `~/.config/git/ignore`) as Git does (#483).
    home: Option<OsString>,
    xdg_config_home: Option<OsString>,
}
impl GitReader {
    pub fn new(executable: PathBuf) -> Self {
        Self {
            executable,
            home: std::env::var_os("HOME"),
            xdg_config_home: std::env::var_os("XDG_CONFIG_HOME"),
        }
    }
    /// The reader with another user home and no `XDG_CONFIG_HOME`, for tests.
    pub fn with_home(mut self, home: &Path) -> Self {
        self.home = Some(home.as_os_str().to_owned());
        self.xdg_config_home = None;
        self
    }
    pub async fn summary(&self, root: &Path) -> GitSummary {
        let head = match self.read(root, "head", None).await {
            Ok(WorkerResponse::Head(Ok(value))) => value,
            Ok(WorkerResponse::Head(Err(reason))) | Err(reason) => return unavailable(reason),
            _ => return unavailable(GitReason::InvalidRepository),
        };
        let reason = match self.read(root, "summary", None).await {
            Ok(WorkerResponse::Summary(GitSummary::Available {
                head: measured_head,
                upstream,
                working_tree,
            })) => {
                if measured_head == head.head && upstream == head.upstream {
                    return head.with_working_tree(working_tree);
                }
                GitReason::GitChanged
            }
            Ok(WorkerResponse::Summary(GitSummary::Unavailable { reason })) | Err(reason) => reason,
            _ => GitReason::InvalidRepository,
        };
        head.with_working_tree(GitWorkingTree::Unavailable { reason })
    }
    pub async fn status(&self, root: &Path) -> GitStatus {
        match self.read(root, "status", None).await {
            Ok(WorkerResponse::Status(value)) => value,
            Err(reason) => GitStatus {
                git: unavailable(reason),
                changes: None,
            },
            _ => GitStatus {
                git: unavailable(GitReason::InvalidRepository),
                changes: None,
            },
        }
    }
    pub async fn diff(&self, root: &Path, path: &str) -> Result<GitDiff, GitRequestError> {
        validate_path(path)?;
        match self.read(root, "diff", Some(path)).await {
            Ok(WorkerResponse::Diff(value)) => value,
            Err(reason) => Ok(GitDiff {
                git: unavailable(reason),
                file: None,
            }),
            _ => Ok(GitDiff {
                git: unavailable(GitReason::InvalidRepository),
                file: None,
            }),
        }
    }
    async fn read(
        &self,
        root: &Path,
        mode: &str,
        path: Option<&str>,
    ) -> Result<WorkerResponse, GitReason> {
        let mut command = Command::new(&self.executable);
        command
            .arg("git-read")
            .arg("--root")
            .arg(root)
            .arg("--mode")
            .arg(mode)
            .env_clear()
            .current_dir(std::env::temp_dir())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        if let Some(path) = path {
            command.arg("--path").arg(path);
        }
        if let Some(home) = &self.home {
            command.env("HOME", home);
        }
        if let Some(config) = &self.xdg_config_home {
            command.env("XDG_CONFIG_HOME", config);
        }
        let child = command.spawn().map_err(|_| GitReason::Unreadable)?;
        let mut guard = ChildGuard(Some(child));
        let result = tokio::time::timeout(READ_DEADLINE, async {
            let child = guard.0.as_mut().ok_or(GitReason::Unreadable)?;
            let stdout = child.stdout.take().ok_or(GitReason::Unreadable)?;
            let mut bytes = Vec::new();
            stdout
                .take((RESPONSE_LIMIT + 1) as u64)
                .read_to_end(&mut bytes)
                .await
                .map_err(|_| GitReason::Unreadable)?;
            if bytes.len() > RESPONSE_LIMIT {
                return Err(GitReason::ResponseTooLarge);
            }
            if !child
                .wait()
                .await
                .map_err(|_| GitReason::Unreadable)?
                .success()
            {
                return Err(GitReason::InvalidRepository);
            }
            serde_json::from_slice(&bytes).map_err(|_| GitReason::InvalidRepository)
        })
        .await;
        let result = result.unwrap_or(Err(GitReason::DeadlineExceeded));
        if result.is_err()
            && let Some(child) = guard.0.as_mut()
        {
            let _ = child.start_kill();
            let _ = child.wait().await;
        }
        result
    }
}
struct ChildGuard(Option<Child>);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take()
            && child.try_wait().ok().flatten().is_none()
        {
            let _ = child.start_kill();
            tokio::spawn(async move {
                let _ = child.wait().await;
            });
        }
    }
}
pub async fn summary(root: &Path) -> GitSummary {
    match std::env::current_exe() {
        Ok(executable) => GitReader::new(executable).summary(root).await,
        Err(_) => unavailable(GitReason::Unreadable),
    }
}
pub async fn status(root: &Path) -> GitStatus {
    match std::env::current_exe() {
        Ok(executable) => GitReader::new(executable).status(root).await,
        Err(_) => GitStatus {
            git: unavailable(GitReason::Unreadable),
            changes: None,
        },
    }
}
pub async fn diff(root: &Path, path: &str) -> Result<GitDiff, GitRequestError> {
    validate_path(path)?;
    match std::env::current_exe() {
        Ok(executable) => GitReader::new(executable).diff(root, path).await,
        Err(_) => Ok(GitDiff {
            git: unavailable(GitReason::Unreadable),
            file: None,
        }),
    }
}

#[doc(hidden)]
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "mode", content = "result", rename_all = "lowercase")]
pub enum WorkerResponse {
    Head(Result<HeadSummary, GitReason>),
    Summary(GitSummary),
    Status(GitStatus),
    Diff(Result<GitDiff, GitRequestError>),
}
fn failed(mode: &str, reason: GitReason) -> WorkerResponse {
    match mode {
        "head" => WorkerResponse::Head(Err(reason)),
        "summary" => WorkerResponse::Summary(unavailable(reason)),
        "diff" => WorkerResponse::Diff(Ok(GitDiff {
            git: unavailable(reason),
            file: None,
        })),
        _ => WorkerResponse::Status(GitStatus {
            git: unavailable(reason),
            changes: None,
        }),
    }
}
/// Only the hidden own-binary command calls this synchronous library worker.
#[doc(hidden)]
pub fn read_in_child(root: &Path, mode: &str, path: Option<&str>) -> WorkerResponse {
    if mode == "diff" && path.is_none_or(|value| validate_path(value).is_err()) {
        return WorkerResponse::Diff(Err(GitRequestError::InvalidPath));
    }
    match reader::measure(root, mode, path) {
        Ok(response) => response,
        Err(reason) => failed(mode, reason),
    }
}
struct BoundedOutput(Vec<u8>);
impl Write for BoundedOutput {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.0.len().saturating_add(bytes.len()) > RESPONSE_LIMIT {
            return Err(io::Error::other("Git response limit"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
#[doc(hidden)]
pub fn write_child_response(root: &Path, mode: &str, path: Option<&str>) -> io::Result<()> {
    let response = read_in_child(root, mode, path);
    let mut bytes = BoundedOutput(Vec::new());
    if serde_json::to_writer(&mut bytes, &response).is_err() {
        bytes.0.clear();
        serde_json::to_writer(&mut bytes, &failed(mode, GitReason::ResponseTooLarge))?;
    }
    io::stdout().lock().write_all(&bytes.0)
}
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeadSummary {
    head: GitHead,
    upstream: Option<GitUpstream>,
}
impl HeadSummary {
    fn with_working_tree(self, working_tree: GitWorkingTree) -> GitSummary {
        GitSummary::Available {
            head: self.head,
            upstream: self.upstream,
            working_tree,
        }
    }
}
