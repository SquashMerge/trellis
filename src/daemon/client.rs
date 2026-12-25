//! Reconnection policy: repeat only read-only calls after uncertain delivery.
use super::protocol::{self, Reply, Request};
use crate::mcp::admission;
use std::io;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallError {
    DaemonUnavailable,
    DeadlineExceeded,
    OutcomeUnknown,
}
impl CallError {
    pub fn code(self) -> &'static str {
        match self {
            Self::DaemonUnavailable => "daemon_unavailable",
            Self::DeadlineExceeded => "deadline_exceeded",
            Self::OutcomeUnknown => "outcome_unknown",
        }
    }
}

/// How long a CLI, `serve` or `trellis mcp` attach waits out an explicit
/// daemon stop before it fails (#1293, owner ruling 2026-11-26).
pub const STOP_WAIT: Duration = Duration::from_secs(60);
/// The connect and the attach exchange of one MCP attach, each at most this long.
const ATTACH_TIMEOUT: Duration = Duration::from_secs(5);

/// How long the `trellis mcp` launch attach waits out a stop; a fixture may shorten it.
fn mcp_stop_wait() -> Duration {
    #[cfg(feature = "test-support")]
    if let Some(millis) = std::env::var("TRELLIS_TEST_MCP_STOP_WAIT_MS")
        .ok()
        .and_then(|value| value.parse().ok())
    {
        return Duration::from_millis(millis);
    }
    STOP_WAIT
}
/// How often a waiting CLI reports on stderr, as the first-index wait does (#842).
const STOP_WAIT_PROGRESS: Duration = Duration::from_secs(10);

/// A client's wait for a stopping daemon to exit. Each `daemon_stopping`
/// answer pauses briefly, then the client connects again; once the old owner
/// has released, that connect re-runs the election and reaches the successor.
///
/// One deadline covers the whole wait: each attempt inside it gets only the
/// [`remaining`](Self::remaining) budget for its connect and its reply, so no
/// attempt outlives the bound.
pub struct StopWait {
    started: Instant,
    deadline: Instant,
    reported: Option<Instant>,
}

impl StopWait {
    pub fn new(bound: Duration) -> Self {
        Self::until(Instant::now() + bound)
    }

    /// A wait that ends at `deadline`, such as a command's own whole-call bound.
    pub fn until(deadline: Instant) -> Self {
        Self {
            started: Instant::now(),
            deadline,
            reported: None,
        }
    }

    /// What is left of the wait, at least 1 ms so it can bound a socket timeout.
    pub fn remaining(&self) -> Duration {
        self.deadline
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(1))
    }

    /// The wait's one absolute deadline.
    pub fn deadline(&self) -> Instant {
        self.deadline
    }

    /// Whether the wait's deadline has passed.
    pub fn expired(&self) -> bool {
        Instant::now() >= self.deadline
    }

    /// False once the bound has passed. Otherwise report progress (at most
    /// every 10 s) and pause before the next attempt.
    pub fn pause(&mut self, progress: &mut dyn FnMut(String)) -> bool {
        let now = Instant::now();
        let deadline = self.deadline;
        if now >= deadline {
            return false;
        }
        if self
            .reported
            .is_none_or(|at| now.duration_since(at) >= STOP_WAIT_PROGRESS)
        {
            progress(format!(
                "trellis: the daemon is stopping; waiting to reach its successor ({}s elapsed, waiting up to {}s)",
                now.duration_since(self.started).as_secs(),
                deadline.duration_since(self.started).as_secs()
            ));
            self.reported = Some(now);
        }
        thread::sleep(Duration::from_millis(50).min(deadline - now));
        true
    }
}

/// Progress of a CLI's stop wait goes to stderr; a closed stderr cannot fail it.
pub fn stderr_progress(message: String) {
    use std::io::Write;
    let _ = writeln!(io::stderr(), "{message}");
}

/// The starter reports election loss separately from unexpected startup failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartOutcome {
    Started,
    ElectionInProgress,
}

/// One connect to the daemon socket at `path` within `deadline`, never starting one (#1463).
/// Nothing is attempted once the deadline has passed (`TimedOut`). The connect is a single
/// non-blocking attempt, as the socket sweep's is, so a listener whose accept queue is full
/// cannot hold the caller: Linux reports that as `EAGAIN` (`WouldBlock`), returned at once
/// like every other failure, such as no listener. Only a connect still in progress is waited
/// on, for writability, until the deadline. The stream comes back blocking; its I/O is
/// bounded by the caller.
pub fn connect_until(path: &Path, deadline: Instant) -> io::Result<UnixStream> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    let timed_out = || io::Error::new(io::ErrorKind::TimedOut, "daemon socket connect timed out");
    if Instant::now() >= deadline {
        return Err(timed_out());
    }
    let bytes = path.as_os_str().as_encoded_bytes();
    let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    if bytes.is_empty() || bytes.len() >= address.sun_path.len() || bytes.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "socket path does not fit",
        ));
    }
    address.sun_family = libc::AF_UNIX as libc::sa_family_t;
    for (slot, byte) in address.sun_path.iter_mut().zip(bytes) {
        *slot = *byte as libc::c_char;
    }
    let length = std::mem::offset_of!(libc::sockaddr_un, sun_path) + bytes.len() + 1;
    let raw = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0) };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `raw` is a socket just opened and owned by nothing else.
    let socket = unsafe { OwnedFd::from_raw_fd(raw) };
    let fd = socket.as_raw_fd();
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0
        || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0
        || unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } < 0
    {
        return Err(io::Error::last_os_error());
    }
    let connected = unsafe {
        libc::connect(
            fd,
            (&raw const address).cast::<libc::sockaddr>(),
            length as libc::socklen_t,
        )
    };
    if connected != 0 {
        let error = io::Error::last_os_error();
        if !matches!(error.raw_os_error(), Some(libc::EINPROGRESS | libc::EINTR)) {
            return Err(error);
        }
        // In progress: wait for it to complete, within the deadline, without connecting again.
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(timed_out());
            }
            let mut ready = libc::pollfd {
                fd,
                events: libc::POLLOUT,
                revents: 0,
            };
            let millis = left.as_millis().clamp(1, i32::MAX as u128) as libc::c_int;
            match unsafe { libc::poll(&mut ready, 1, millis) } {
                1.. => break,
                0 => return Err(timed_out()),
                _ => {
                    let error = io::Error::last_os_error();
                    if error.kind() != io::ErrorKind::Interrupted {
                        return Err(error);
                    }
                }
            }
        }
        let mut pending: libc::c_int = 0;
        let mut size = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
        if unsafe {
            libc::getsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_ERROR,
                (&raw mut pending).cast(),
                &mut size,
            )
        } < 0
        {
            return Err(io::Error::last_os_error());
        }
        if pending != 0 {
            return Err(io::Error::from_raw_os_error(pending));
        }
    }
    if unsafe { libc::fcntl(fd, libc::F_SETFL, flags) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(UnixStream::from(socket))
}

/// Start is invoked only after a failed initial connect. Concurrent starters may both
/// invoke it; the daemon's flock elects exactly one listener.
pub fn connect_or_start(
    socket: &Path,
    mut start: impl FnMut() -> io::Result<StartOutcome>,
    timeout: Duration,
) -> io::Result<UnixStream> {
    if let Ok(stream) = UnixStream::connect(socket) {
        return Ok(stream);
    }
    let _ = start()?; // An election loser waits for the winner within the same deadline.
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(stream) = UnixStream::connect(socket) {
            return Ok(stream);
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "daemon unavailable",
            ));
        }
        thread::sleep(Duration::from_millis(20));
    }
}

/// [`connect_or_start`] under an owning absolute `deadline`, as a stop wait's
/// reconnect needs (#1293): the deadline is checked before the first connect,
/// after it, after the start and after every later connect, and each pause is
/// capped at what is left. A single blocking connect or start may finish past
/// the deadline, but nothing it yields after the deadline is accepted.
pub fn connect_or_start_until(
    socket: &Path,
    mut start: impl FnMut() -> io::Result<StartOutcome>,
    deadline: Instant,
) -> io::Result<UnixStream> {
    let expired = || io::Error::new(io::ErrorKind::TimedOut, "daemon unavailable");
    let live = || Instant::now() < deadline;
    if !live() {
        return Err(expired());
    }
    if let Ok(stream) = UnixStream::connect(socket) {
        return if live() { Ok(stream) } else { Err(expired()) };
    }
    if !live() {
        return Err(expired());
    }
    let _ = start()?; // An election loser waits for the winner within the same deadline.
    loop {
        if !live() {
            return Err(expired());
        }
        if let Ok(stream) = UnixStream::connect(socket) {
            return if live() { Ok(stream) } else { Err(expired()) };
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(expired());
        }
        thread::sleep(left.min(Duration::from_millis(20)));
    }
}

/// What one probe of a stopping owner observed.
enum OwnerProbe {
    /// The owner still answers `daemon_stopping`.
    Stopping,
    /// The owner has released: nothing listens, or a successor answered.
    Released,
}

/// One no-op request to the daemon at `socket`, within `deadline`.
fn probe_owner(socket: &Path, deadline: Instant) -> io::Result<OwnerProbe> {
    let mut stream = match UnixStream::connect(socket) {
        Ok(stream) => stream,
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            return Ok(OwnerProbe::Released);
        }
        Err(error) => return Err(error),
    };
    let request = Request {
        id: 1,
        operation: "daemon_probe".into(),
        payload: serde_json::json!({}),
    };
    protocol::write_frame_until(&mut stream, &request, deadline)?;
    let reply: Reply = protocol::read_frame_until(&mut stream, deadline)?;
    Ok(if protocol::is_stopping(&reply.payload) {
        OwnerProbe::Stopping
    } else {
        OwnerProbe::Released
    })
}

/// A second `trellis daemon stop` waits for the stop already under way (#1293).
/// `Ok` only once a release was observed. Every probe runs on the wait's owning
/// deadline, checked before and after it; expiry is the typed `daemon_stopping`,
/// and a probe that fails is a typed `daemon_unavailable`, never a release.
pub fn wait_for_stopping_owner(
    socket: &Path,
    wait: &mut StopWait,
    progress: &mut dyn FnMut(String),
) -> io::Result<()> {
    let stopping = || io::Error::other(protocol::DaemonStopping);
    loop {
        if wait.expired() {
            return Err(stopping());
        }
        let probe = probe_owner(
            socket,
            wait.deadline().min(Instant::now() + Duration::from_secs(2)),
        );
        if wait.expired() {
            return Err(stopping());
        }
        match probe {
            Ok(OwnerProbe::Released) => return Ok(()),
            Ok(OwnerProbe::Stopping) => {}
            Err(_) => {
                return Err(io::Error::other(
                    "daemon_unavailable: the stopping daemon did not answer its probe",
                ));
            }
        }
        if !wait.pause(progress) {
            return Err(stopping());
        }
    }
}

/// Metrics uses the caller's remaining ingress budget, capped at five seconds.
/// Start the attempt clock before the first connect or daemon election; a
/// late successful connect/start never admits a request.
pub fn connect_or_start_metrics(
    mut connect: impl FnMut() -> io::Result<UnixStream>,
    mut start: impl FnMut() -> io::Result<StartOutcome>,
    timeout: Duration,
) -> io::Result<UnixStream> {
    let deadline = Instant::now() + timeout;
    let expired = || io::Error::new(io::ErrorKind::TimedOut, "daemon unavailable");
    if let Ok(stream) = connect() {
        if Instant::now() >= deadline {
            return Err(expired());
        }
        return Ok(stream);
    }
    if Instant::now() >= deadline {
        return Err(expired());
    }
    let _ = start()?;
    loop {
        if Instant::now() >= deadline {
            return Err(expired());
        }
        if let Ok(stream) = connect() {
            if Instant::now() >= deadline {
                return Err(expired());
            }
            return Ok(stream);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(expired());
        }
        thread::sleep(remaining.min(Duration::from_millis(20)));
    }
}

pub fn call(
    request: &Request,
    read_only: bool,
    connect: impl FnMut() -> io::Result<UnixStream>,
) -> Result<Reply, CallError> {
    call_until(request, read_only, connect, None)
}

/// [`call`], bounded by `deadline` when one is given: every frame of the reply,
/// progress included, is read by it, and a reply that completes after it is
/// refused, so a stop wait's deadline holds across the attempt (#1293).
pub fn call_until(
    request: &Request,
    read_only: bool,
    mut connect: impl FnMut() -> io::Result<UnixStream>,
    deadline: Option<Instant>,
) -> Result<Reply, CallError> {
    let attempts = if read_only { 2 } else { 1 };
    // Past the deadline nothing is connected or written: the request was not
    // sent, so even a mutation reports `daemon_unavailable`, never a replay.
    let expired = || deadline.is_some_and(|deadline| Instant::now() >= deadline);
    for attempt in 0..attempts {
        if expired() {
            return Err(CallError::DaemonUnavailable);
        }
        let mut stream = match connect() {
            Ok(stream) => stream,
            Err(_) if attempt + 1 < attempts => continue,
            Err(_) => return Err(CallError::DaemonUnavailable),
        };
        if expired() {
            return Err(CallError::DaemonUnavailable);
        }
        // A partially written request can still have reached the server. Never replay
        // a mutation after attempting its write, including when the reply is lost.
        let written = match deadline {
            Some(deadline) => protocol::write_frame_until(&mut stream, request, deadline),
            None => protocol::write_frame(&mut stream, request),
        };
        if written.is_err() {
            if read_only && attempt + 1 < attempts {
                continue;
            }
            return Err(if read_only {
                CallError::DaemonUnavailable
            } else {
                CallError::OutcomeUnknown
            });
        }
        match read_reply_bounded(&mut stream, request.id, deadline) {
            Ok(reply) => return Ok(reply),
            Err(error)
                if read_only
                    && matches!(
                        error.kind(),
                        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                    ) =>
            {
                return Err(CallError::DeadlineExceeded);
            }
            Err(_) if read_only && attempt + 1 < attempts => continue,
            Err(_) if read_only => return Err(CallError::DaemonUnavailable),
            Err(_) => return Err(CallError::OutcomeUnknown),
        }
    }
    Err(CallError::DaemonUnavailable)
}

/// Metrics retries are read-only, but neither ingress nor the full response
/// receives a fresh clock on reconnect.
pub fn call_metrics(
    request: &Request,
    ingress_deadline: Instant,
    end_deadline: Instant,
    mut connect: impl FnMut(Duration) -> io::Result<UnixStream>,
) -> Result<Reply, CallError> {
    for attempt in 0..2 {
        let remaining = match ingress_deadline.checked_duration_since(Instant::now()) {
            Some(remaining) if !remaining.is_zero() => remaining,
            _ => return Err(CallError::DaemonUnavailable),
        };
        let mut stream = match connect(remaining.min(Duration::from_secs(5))) {
            Ok(stream) if Instant::now() < ingress_deadline => stream,
            _ if attempt == 0 => continue,
            _ => return Err(CallError::DaemonUnavailable),
        };
        let reply = (|| {
            protocol::write_preface_until(&mut stream, ingress_deadline)?;
            protocol::write_frame_until(&mut stream, request, ingress_deadline)?;
            let admission: Reply = protocol::read_frame_until(&mut stream, ingress_deadline)?;
            // A stopping daemon answers before admission (#1293): pass it up.
            if admission.id == request.id && protocol::is_stopping(&admission.payload) {
                return Ok(admission);
            }
            if admission.id != request.id
                || admission.payload != serde_json::json!({"admitted": true})
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid metrics admission",
                ));
            }
            read_reply_until(&mut stream, request.id, Some(end_deadline))
        })();
        match reply {
            Ok(reply) => return Ok(reply),
            Err(_) if attempt == 0 && Instant::now() < ingress_deadline => continue,
            Err(_) => return Err(CallError::DaemonUnavailable),
        }
    }
    Err(CallError::DaemonUnavailable)
}

/// One large daemon reply is a sequence of individually bounded frames. The
/// final JSON is parsed only after every frame with the same request ID arrives.
/// A CLI reply, under `deadline` when one is given. Unlike a metrics reply it has
/// no 64 MiB cap of its own.
fn read_reply_bounded(
    stream: &mut UnixStream,
    id: u64,
    deadline: Option<Instant>,
) -> io::Result<Reply> {
    read_reply_capped(stream, id, deadline, false)
}

fn read_reply_until(
    stream: &mut UnixStream,
    id: u64,
    deadline: Option<Instant>,
) -> io::Result<Reply> {
    read_reply_capped(stream, id, deadline, deadline.is_some())
}

fn read_reply_capped(
    stream: &mut UnixStream,
    id: u64,
    deadline: Option<Instant>,
    capped: bool,
) -> io::Result<Reply> {
    let read = |stream: &mut UnixStream| -> io::Result<Reply> {
        match deadline {
            Some(deadline) => protocol::read_frame_until(stream, deadline),
            None => protocol::read_frame(stream),
        }
    };
    let check = || -> io::Result<()> {
        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "metrics result deadline exceeded",
            ))
        } else {
            Ok(())
        }
    };
    let mut reply: Reply = read(stream)?;
    check()?;
    if reply.id != id {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "daemon reply ID mismatch",
        ));
    }
    // Progress of a CLI read's wait for the first index precedes its reply
    // (#842). It goes to stderr; a closed stderr cannot fail the read.
    while let Some(progress) = reply.payload.get("progress") {
        {
            use std::io::Write;
            let _ = writeln!(io::stderr(), "{}", progress.as_str().unwrap_or_default());
        }
        reply = read(stream)?;
        check()?;
        if reply.id != id {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "daemon reply ID mismatch",
            ));
        }
    }
    if reply.payload.get("chunk").is_none() {
        return Ok(reply);
    }
    let mut bytes = Vec::new();
    loop {
        let chunk = reply
            .payload
            .get("chunk")
            .and_then(|value| value.as_str())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid daemon chunk"))?;
        let part = hex::decode(chunk).map_err(io::Error::other)?;
        bytes.extend_from_slice(&part);
        if capped && bytes.len() > 64 * 1024 * 1024 + 4096 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "metrics reply too large",
            ));
        }
        check()?;
        let more = reply
            .payload
            .get("more")
            .and_then(|value| value.as_bool())
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "missing daemon chunk flag")
            })?;
        if !more {
            let payload = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
            check()?;
            return Ok(Reply { id, payload });
        }
        reply = read(stream)?;
        check()?;
        if reply.id != id {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "daemon reply ID mismatch",
            ));
        }
    }
}

/// Attach the original verified launch identity to every daemon generation.
fn attach_mcp(
    mut stream: UnixStream,
    workspace: &crate::store::topology::WorkspaceIdentity,
    schemas: crate::mcp::catalog::OutputSchemas,
    tool_set: crate::mcp::catalog::ToolSet,
    text_results: bool,
    attachments: &[protocol::McpAttachment],
    deadline: Instant,
) -> io::Result<UnixStream> {
    let request = Request {
        id: 1,
        operation: "mcp".into(),
        payload: serde_json::json!({
            "workspace": workspace.root,
            "device": workspace.device,
            "inode": workspace.inode,
            // Frames carry the relay's own ID (Decision 0009 §7).
            "relay": true,
            "mcpIdentity": protocol::mcp_identity(),
            "attachments": attachments,
            // `trellis mcp --full-output-schemas` (#1590).
            "fullOutputSchemas": schemas == crate::mcp::catalog::OutputSchemas::Full,
            "toolSet": tool_set,
            // `trellis mcp --text-results`: compact Explore pages fit its text (#1852).
            "textResults": text_results,
        }),
    };
    // One absolute deadline for the request and its reply (#1293).
    protocol::write_frame_until(&mut stream, &request, deadline)?;
    let reply: Reply = protocol::read_frame_until(&mut stream, deadline)?;
    if reply.id != request.id {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "daemon reply ID mismatch",
        ));
    }
    if let Some(error) = reply.payload.get("error").and_then(|v| v.as_str()) {
        if error.starts_with(protocol::MCP_RESTART_REQUIRED) {
            return Err(io::Error::other(protocol::McpRestartRequired));
        }
        if error.starts_with(protocol::DAEMON_STOPPING) {
            return Err(io::Error::other(protocol::DaemonStopping));
        }
        return Err(io::Error::other(error.to_owned()));
    }
    protocol::check_mcp_identity(reply.payload.get("mcpIdentity"))?;
    if reply.payload.get("result") != Some(&serde_json::Value::Bool(true)) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid MCP attach reply",
        ));
    }
    stream.set_read_timeout(Some(Duration::from_millis(50)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    Ok(stream)
}

fn mcp_failure(
    value: &serde_json::Value,
    code: &str,
    workspace: &crate::store::topology::WorkspaceIdentity,
    tool_set: crate::mcp::catalog::ToolSet,
) -> serde_json::Value {
    use serde_json::json;
    let id = value.get("id").cloned().unwrap_or_default();
    if code == protocol::MCP_RESTART_REQUIRED {
        return json!({"jsonrpc":"2.0", "id":id, "error":{
            "code":-32603, "message":protocol::MCP_RESTART_MESSAGE,
            "data":{"code":protocol::MCP_RESTART_REQUIRED, "retryable":false}
        }});
    }
    if code == protocol::DAEMON_STOPPING
        && value.get("method").and_then(|v| v.as_str()) == Some("tools/call")
        && let Some(name) = value
            .pointer("/params/name")
            .and_then(|v| v.as_str())
            .filter(|name| crate::mcp::catalog::known(name))
    {
        // Application validation still takes precedence; nothing was answered.
        let envelope = match crate::mcp::tools::validate_in(
            name,
            value.pointer("/params/arguments"),
            tool_set,
        ) {
            Err(error) => crate::mcp::tools::failure(&id, error),
            Ok(_) => crate::mcp::tools::failure(&id, protocol::DAEMON_STOPPING),
        };
        let modern = value.pointer("/params/_meta").is_some();
        return json!({"jsonrpc":"2.0","id":id,
            "result":crate::mcp::tools::result(name, envelope, modern)});
    }
    if code == protocol::DAEMON_STOPPING {
        return json!({"jsonrpc":"2.0","id":id,"error":{"code":-32603,
            "message":protocol::DAEMON_STOPPING_MESSAGE,
            "data":{"code":protocol::DAEMON_STOPPING,"retryable":true}}});
    }
    if matches!(code, "daemon_unavailable" | "selection_unavailable")
        && value.get("method").and_then(|v| v.as_str()) == Some("tools/call")
        && value
            .pointer("/params/name")
            .and_then(|v| v.as_str())
            .is_some_and(crate::mcp::catalog::known)
    {
        // An interrupted attachment has not verified any answering checkout.
        // Validate application fields before classifying an attempted selection.
        let name = value
            .pointer("/params/name")
            .and_then(|v| v.as_str())
            .unwrap();
        let arguments = value.pointer("/params/arguments");
        let selected = arguments
            .and_then(serde_json::Value::as_object)
            .and_then(|object| object.get("workspace"));
        let envelope = if let Err(error) = crate::mcp::tools::validate_in(name, arguments, tool_set)
        {
            let mut failure = crate::mcp::tools::failure(&id, error);
            if let Some(selected) = selected
                && let Some(object) = arguments.and_then(serde_json::Value::as_object)
            {
                let mut without = object.clone();
                without.remove("workspace");
                if crate::mcp::tools::validate_in(
                    name,
                    Some(&serde_json::Value::Object(without)),
                    tool_set,
                )
                .is_ok()
                    && selected.as_str().is_none_or(|path| path.len() > 4096)
                {
                    failure["error"]["attemptedWorkspace"] = crate::mcp::tools::attempted(selected);
                }
            }
            failure
        } else {
            let attempted = selected.cloned().unwrap_or_else(|| json!(workspace.root));
            let reason = if selected
                .and_then(serde_json::Value::as_str)
                .is_some_and(|path| !std::path::Path::new(path).is_absolute())
            {
                crate::daemon::registry::SelectionError::NotAbsolute
            } else {
                crate::daemon::registry::SelectionError::Unavailable
            };
            crate::mcp::tools::selection_failure(&id, reason, &attempted)
        };
        let modern = value.pointer("/params/_meta").is_some();
        return json!({"jsonrpc":"2.0","id":id,
            "result":crate::mcp::tools::result(name, envelope, modern)});
    }
    json!({"jsonrpc":"2.0","id":id,
        "error":{"code":-32603,"message":"Internal error","data":{"code":code}}})
}

/// Apply the daemon's own pure admission reducer to protocol decisions that
/// cannot be delegated to a disconnected or saturated daemon generation.
fn protocol_event(
    request: crate::mcp::wire::Request,
    mode: crate::mcp::session::Mode,
    tool_set: crate::mcp::catalog::ToolSet,
) -> (crate::mcp::session::Event, crate::mcp::session::Mode) {
    use crate::mcp::{session, wire};
    use serde_json::json;
    let mut session = session::Session::new().with_tool_set(tool_set);
    let allows = |name: &str| tool_set.allows(name);
    let bootstrap = match mode {
        session::Mode::Unselected => None,
        session::Mode::Modern => Some((
            "server/discover",
            json!({"_meta":{
                "io.modelcontextprotocol/protocolVersion":"2026-07-28",
                "io.modelcontextprotocol/clientCapabilities":{}
            }}),
        )),
        session::Mode::LegacyAwaitInitialized | session::Mode::LegacyReady => Some((
            "initialize",
            json!({"protocolVersion":"2025-11-25",
                "capabilities":{},"clientInfo":{"name":"relay","version":"1"}}),
        )),
    };
    if let Some((method, params)) = bootstrap {
        let seed = wire::Request {
            id: Some(json!("relay-bootstrap")),
            key: Some(wire::IdKey::String("relay-bootstrap".into())),
            method: method.into(),
            params: Some(params),
        };
        let session::Event::Admitted(admission) = session.accept(seed, allows) else {
            unreachable!("fixed relay bootstrap must be valid")
        };
        let prepared = session
            .prepare(admission.token, json!(null))
            .expect("bootstrap pending");
        session.commit(prepared).expect("bootstrap committed");
        if mode == session::Mode::LegacyReady {
            let notification = wire::Request {
                id: None,
                key: None,
                method: "notifications/initialized".into(),
                params: None,
            };
            let _ = session.accept(notification, allows);
        }
    }
    let event = session.accept(request, allows);
    (event, session.mode())
}

/// Frames from the stdin reader, each with the stdin offset where it ends and
/// the instant the reader completed it (protocol acceptance, Decision 0009 §7).
type FrameReceiver = std::sync::mpsc::Receiver<(crate::mcp::wire::Frame, u64, Instant)>;

/// Lets the relay prove that every byte the client wrote before a decision
/// point has reached the frame channel (#127). Each read and its byte count
/// happen under `io`, so `read_total + FIONREAD` sampled under the same lock
/// counts exactly the bytes written so far. Each time the reader asks for more
/// input, which `BufReader` does only after every complete frame before that
/// offset has been sent, it publishes the offset as `ready_through`.
struct StdinFence {
    fd: std::os::fd::RawFd,
    io: std::sync::Mutex<()>,
    read_total: std::sync::atomic::AtomicU64,
    ready_through: std::sync::atomic::AtomicU64,
    closed: std::sync::atomic::AtomicBool,
    #[cfg(test)]
    fail_fionread: std::sync::atomic::AtomicBool,
    #[cfg(test)]
    fail_poll: std::sync::atomic::AtomicBool,
    /// While set, the reader waits after `poll` wakes it, leaving input unread.
    #[cfg(test)]
    hold_reads: std::sync::atomic::AtomicBool,
    /// Runs once between measuring pending bytes and checking for hang-up.
    #[cfg(test)]
    between_measures: std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// Runs once, immediately after the decision offset is sampled.
    #[cfg(test)]
    after_sample: std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl StdinFence {
    fn new(fd: std::os::fd::RawFd) -> Self {
        Self {
            fd,
            io: std::sync::Mutex::new(()),
            read_total: Default::default(),
            ready_through: Default::default(),
            closed: Default::default(),
            #[cfg(test)]
            fail_fionread: Default::default(),
            #[cfg(test)]
            fail_poll: Default::default(),
            #[cfg(test)]
            hold_reads: Default::default(),
            #[cfg(test)]
            between_measures: Default::default(),
            #[cfg(test)]
            after_sample: Default::default(),
        }
    }

    /// The decision offset: how far the client's input had reached, or `None`
    /// when that cannot be measured, so the decision cannot be fenced.
    ///
    /// Under the reader's lock, measure pending bytes, then check for hang-up.
    /// EOF occupies its own position, one past the last byte. Without hang-up,
    /// the decision instant is the measurement. With hang-up (macOS and Linux
    /// both report POLLHUP once no writer remains, even with bytes buffered),
    /// the client closed before the check; a closed pipe cannot grow, so
    /// measure again and fence EOF past every byte written before the close.
    fn written(&self) -> Option<u64> {
        use std::sync::atomic::Ordering::SeqCst;
        let sampled = {
            let _io = self.io.lock().unwrap();
            (|| {
                let pending = self.pending()?;
                #[cfg(test)]
                {
                    let hook = self.between_measures.lock().unwrap().take();
                    if let Some(hook) = hook {
                        hook();
                    }
                }
                let read = self.read_total.load(SeqCst);
                if self.hung_up()? {
                    Some(read + self.pending()? + 1)
                } else {
                    Some(read + pending)
                }
            })()
        };
        #[cfg(test)]
        {
            // Release the hook's lock first: a hook may sample again.
            let hook = self.after_sample.lock().unwrap().take();
            if let Some(hook) = hook {
                hook();
            }
        }
        sampled
    }

    /// Unread bytes in the pipe.
    fn pending(&self) -> Option<u64> {
        #[cfg(test)]
        if self.fail_fionread.load(std::sync::atomic::Ordering::SeqCst) {
            return None;
        }
        let mut pending: libc::c_int = 0;
        (unsafe { libc::ioctl(self.fd, libc::FIONREAD, &mut pending) } == 0)
            .then_some(pending.max(0) as u64)
    }

    /// Whether no writer remains. A failed check is unmeasurable, never "open".
    fn hung_up(&self) -> Option<bool> {
        #[cfg(test)]
        if self.fail_poll.load(std::sync::atomic::Ordering::SeqCst) {
            return None;
        }
        let mut ready = libc::pollfd {
            fd: self.fd,
            events: libc::POLLIN,
            revents: 0,
        };
        loop {
            let rc = unsafe { libc::poll(&mut ready, 1, 0) };
            if rc >= 0 {
                return Some(rc > 0 && ready.revents & libc::POLLHUP != 0);
            }
            if io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                return None;
            }
        }
    }

    /// Every complete frame within the first `offset` bytes has been sent.
    fn settled(&self, offset: u64) -> bool {
        use std::sync::atomic::Ordering::SeqCst;
        self.closed.load(SeqCst) || self.ready_through.load(SeqCst) >= offset
    }
}

/// Unbuffered reads of one descriptor that publish how far input is settled.
struct FencedReader {
    fd: std::os::fd::RawFd,
    fence: std::sync::Arc<StdinFence>,
}

impl io::Read for FencedReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        use std::sync::atomic::Ordering::SeqCst;
        self.fence
            .ready_through
            .store(self.fence.read_total.load(SeqCst), SeqCst);
        let mut ready = libc::pollfd {
            fd: self.fd,
            events: libc::POLLIN,
            revents: 0,
        };
        loop {
            let rc = unsafe { libc::poll(&mut ready, 1, -1) };
            if rc >= 0 {
                break;
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
        #[cfg(test)]
        while self.fence.hold_reads.load(SeqCst) {
            thread::sleep(Duration::from_millis(1));
        }
        let _io = self.fence.io.lock().unwrap();
        loop {
            let n = unsafe { libc::read(self.fd, buf.as_mut_ptr().cast(), buf.len()) };
            if n >= 0 {
                self.fence.read_total.fetch_add(n as u64, SeqCst);
                return Ok(n as usize);
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }
}

/// Wakes the relay's single thread for stdin, daemon replies or a deadline.
/// A sticky flag: a ring is never lost, only coalesced.
#[derive(Default)]
struct Doorbell {
    rung: std::sync::Mutex<bool>,
    changed: std::sync::Condvar,
}

impl Doorbell {
    fn ring(&self) {
        *self.rung.lock().unwrap() = true;
        self.changed.notify_one();
    }

    /// Block until rung or `deadline` passes (`None`: until rung).
    fn wait(&self, deadline: Option<Instant>) {
        let mut rung = self.rung.lock().unwrap();
        while !*rung {
            match deadline {
                None => rung = self.changed.wait(rung).unwrap(),
                Some(deadline) => {
                    let now = Instant::now();
                    if now >= deadline {
                        break;
                    }
                    rung = self.changed.wait_timeout(rung, deadline - now).unwrap().0;
                }
            }
        }
        *rung = false;
    }
}

/// Spawn the bounded frame reader for one descriptor. Each frame carries the
/// stdin offset just past its last byte.
#[cfg(test)]
fn spawn_frame_reader(
    fd: std::os::fd::RawFd,
) -> io::Result<(FrameReceiver, std::sync::Arc<StdinFence>)> {
    spawn_ringing_frame_reader(fd, None)
}

/// As `spawn_frame_reader`, ringing `doorbell` after every frame it sends.
fn spawn_ringing_frame_reader(
    fd: std::os::fd::RawFd,
    doorbell: Option<std::sync::Arc<Doorbell>>,
) -> io::Result<(FrameReceiver, std::sync::Arc<StdinFence>)> {
    use crate::mcp::wire::{self, Frame};
    use std::sync::atomic::Ordering::SeqCst;
    let fence = std::sync::Arc::new(StdinFence::new(fd));
    let (sender, receiver) = std::sync::mpsc::sync_channel::<(Frame, u64, Instant)>(16);
    let reader_fence = fence.clone();
    thread::Builder::new()
        .name("mcp-stdin-relay".into())
        .spawn(move || {
            let mut reader = io::BufReader::new(FencedReader {
                fd,
                fence: reader_fence.clone(),
            });
            loop {
                let frame = match wire::read_frame(&mut reader) {
                    Ok(frame) => frame,
                    Err(error) => {
                        use std::io::Write;
                        let _ = writeln!(io::stderr(), "MCP stdin read failed: {error}");
                        Frame::Eof
                    }
                };
                let accepted = Instant::now();
                let consumed = reader_fence.read_total.load(SeqCst) - reader.buffer().len() as u64;
                // EOF sits one past the last byte, so it is inside a decision
                // fence only when the client had closed before that decision.
                let end = consumed + u64::from(matches!(frame, Frame::Eof));
                let last = matches!(frame, Frame::Eof);
                let sent = sender.send((frame, end, accepted));
                if let Some(doorbell) = &doorbell {
                    doorbell.ring();
                }
                if sent.is_err() || last {
                    break;
                }
            }
            reader_fence.closed.store(true, SeqCst);
        })?;
    Ok((receiver, fence))
}

/// Capture the selected root before sending; the daemon alone verifies membership.
fn explicit_selection(
    value: &serde_json::Value,
    tool_set: crate::mcp::catalog::ToolSet,
) -> Option<crate::store::topology::WorkspaceIdentity> {
    if value.get("method")?.as_str()? != "tools/call" {
        return None;
    }
    let name = value.pointer("/params/name")?.as_str()?;
    if !crate::mcp::catalog::known(name)
        || crate::mcp::tools::validate_in(name, value.pointer("/params/arguments"), tool_set)
            .is_err()
    {
        return None;
    }
    let path = Path::new(value.pointer("/params/arguments/workspace")?.as_str()?);
    if !path.is_absolute() {
        return None;
    }
    crate::store::topology::WorkspaceIdentity::discover_unattached(Some(path), path).ok()
}

/// A request forwarded to the daemon under the relay's own ID and not yet
/// decided (Decision 0009 §7).
struct Forwarded {
    /// The client's request, with the client's ID.
    value: serde_json::Value,
    /// Its exact bytes, as the client wrote them.
    line: Vec<u8>,
    key: Option<crate::mcp::wire::IdKey>,
    call: bool,
    /// Calls: the strict client-facing reply bound, from the relay's
    /// acceptance. Other requests: the bound for the daemon's reply.
    deadline: Instant,
    /// An interrupted read is replayed once, never more.
    retried: bool,
    /// Captured before forwarding; only an attested attachment reply retains it.
    selection: Option<crate::store::topology::WorkspaceIdentity>,
    /// Its outcome is waiting for a fence: a late daemon reply is dropped.
    due: bool,
    /// An `events/stream` push stream (#1456): it has no reply bound, it counts against its
    /// own limit, and the daemon's notifications for it are written as they come.
    stream: bool,
    /// The daemon connection generation it was last sent on.
    generation: u64,
}

type Reconnect<'a> =
    Box<dyn FnMut(u64, &[protocol::McpAttachment]) -> io::Result<DaemonConnection> + 'a>;

/// One daemon connection generation: replies from it carry its number.
struct DaemonConnection {
    stream: UnixStream,
    generation: u64,
}

/// A daemon reply: its relay ID and the unchanged MCP line, or a broken
/// connection.
type DaemonReply = (u64, io::Result<(u64, Vec<u8>)>);

/// The bound for a daemon reply to a request that is not a tool call.
const RELAY_REPLY_BOUND: Duration = Duration::from_secs(10);
/// Outstanding requests that are not tool calls, per connection.
const RELAY_OUTSTANDING_REQUESTS: usize = 16;
/// The relay ID of the synthetic legacy handshake replayed on reconnect.
const SETUP_RELAY_ID: u64 = 0;

/// Read daemon replies on their own thread, so a reply never waits for stdin.
fn spawn_reply_reader(
    stream: &UnixStream,
    generation: u64,
    replies: std::sync::mpsc::SyncSender<DaemonReply>,
    doorbell: std::sync::Arc<Doorbell>,
) -> io::Result<()> {
    use io::BufRead;
    let reader = stream.try_clone()?;
    thread::Builder::new()
        .name("mcp-daemon-replies".into())
        .spawn(move || {
            let mut reader = io::BufReader::new(reader);
            loop {
                let mut line = Vec::new();
                let read = (|| -> io::Result<Option<Vec<u8>>> {
                    loop {
                        let available = match reader.fill_buf() {
                            Ok(available) => available,
                            Err(error)
                                if matches!(
                                    error.kind(),
                                    io::ErrorKind::WouldBlock
                                        | io::ErrorKind::TimedOut
                                        | io::ErrorKind::Interrupted
                                ) =>
                            {
                                continue;
                            }
                            Err(error) => return Err(error),
                        };
                        if available.is_empty() {
                            return if line.is_empty() {
                                Ok(None)
                            } else {
                                Err(io::Error::new(
                                    io::ErrorKind::InvalidData,
                                    "daemon_unavailable: MCP response interrupted",
                                ))
                            };
                        }
                        let end = available.iter().position(|&b| b == b'\n');
                        let take = end.map_or(available.len(), |at| at + 1);
                        // The daemon's largest frame is its catalog (#165).
                        if line.len() + take > crate::mcp::wire::CATALOG_BYTES + 32 {
                            return Err(io::Error::new(
                                io::ErrorKind::InvalidData,
                                "MCP response too large",
                            ));
                        }
                        line.extend_from_slice(&available[..take]);
                        reader.consume(take);
                        if end.is_some() {
                            line.pop();
                            return Ok(Some(line));
                        }
                    }
                })();
                let reply = match read {
                    Ok(Some(line)) => crate::mcp::wire::split_relay_prefix(&line)
                        .map(|(relay, rest)| (relay, rest.to_vec())),
                    Ok(None) => Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "daemon_unavailable: MCP connection closed",
                    )),
                    Err(error) => Err(error),
                };
                let last = reply.is_err();
                let sent = replies.send((generation, reply));
                doorbell.ring();
                if last || sent.is_err() {
                    break;
                }
            }
        })?;
    Ok(())
}

/// The client-facing backstop includes both the daemon's admission wait and
/// the admitted work deadline. A fixture may override the whole backstop.
fn relay_call_bound() -> Duration {
    #[cfg(feature = "test-support")]
    if let Some(millis) = std::env::var("TRELLIS_TEST_MCP_RELAY_DEADLINE_MS")
        .ok()
        .and_then(|value| value.parse().ok())
    {
        return Duration::from_millis(millis);
    }
    admission::QUEUE_WAIT + crate::mcp::CALL_DEADLINE
}

/// A tool call's admission refusal made by the relay itself, in the closed
/// pre-resolution shape; application validation still takes precedence.
fn relay_admission_failure(
    value: &serde_json::Value,
    reason: admission::Failure,
    workspace: &crate::store::topology::WorkspaceIdentity,
    tool_set: crate::mcp::catalog::ToolSet,
) -> serde_json::Value {
    use serde_json::json;
    let id = value.get("id").cloned().unwrap_or_default();
    if value.get("method").and_then(serde_json::Value::as_str) == Some("prompts/get") {
        return json!({"jsonrpc":"2.0","id":id,"error":{
            "code":-32603,"message":"Architecture prompt unavailable","data":{"code":reason.code()}}});
    }
    let name = value
        .pointer("/params/name")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let arguments = value.pointer("/params/arguments");
    if crate::mcp::tools::validate_in(name, arguments, tool_set).is_err() {
        return mcp_failure(value, "daemon_unavailable", workspace, tool_set);
    }
    let attempted = arguments
        .and_then(serde_json::Value::as_object)
        .and_then(|object| object.get("workspace"))
        .cloned()
        .unwrap_or_else(|| json!(workspace.root));
    let modern = value.pointer("/params/_meta").is_some();
    json!({"jsonrpc":"2.0","id":id,"result":crate::mcp::tools::result(
        name, crate::mcp::tools::admission_failure(&id, reason, &attempted), modern)})
}

/// What a fence established about the client's input (#127, Decision 0009 §7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fence {
    /// Every frame the client completed before the decision was handled.
    Settled,
    /// That input could not be handled by the earliest bound, or could not be
    /// measured: no unseen cancel is claimed settled.
    Unknown,
}

/// The outcome a due decision would write.
enum DueOutcome {
    /// The daemon's exact reply line, under the client's ID.
    Reply(Vec<u8>),
    /// A response the relay decided itself.
    Response(serde_json::Value),
    /// The relay's own deadline passed without a daemon reply.
    Expired,
    /// A notification on a push stream (#1456), written only while the stream is open.
    Notification(Vec<u8>),
}

/// An ID-bearing outcome waiting for its fence. It keeps only what its
/// decision needs, not the request, so many can be held cheaply.
struct Due {
    /// The client's ID.
    id: serde_json::Value,
    /// For a call: the deadline_exceeded answer, decided up front.
    expired: Option<serde_json::Value>,
    outcome: DueOutcome,
    /// A call's original deadline, from its acceptance.
    deadline: Option<Instant>,
    /// Settling for this outcome ends by this.
    bound: Instant,
    /// The forwarded request this decides.
    relay: Option<u64>,
    /// A call's span, when telemetry is on (#1442).
    trace: Option<crate::telemetry::McpCall>,
}

/// Undecided notifications one stream may hold; beyond it they are dropped (#1456).
const STREAM_BACKLOG: usize = 16;
/// Daemon frames the reply reader may hold for the relay loop; beyond it the reader waits,
/// and the daemon's writes wait behind it (#1456).
const REPLY_CHANNEL: usize = 64;

/// Outcomes held for a fence. With this many due, the relay reads no more
/// input until they are decided; any it cannot settle by its bound becomes
/// outcome_unknown. Each is small, and this covers every frame a 64 KiB pipe
/// can hold before a fence samples it, so the cap binds only on larger
/// buffers (memory stays bounded under continuous input).
const MAX_DUE: usize = 2048;

/// The relay between the agent's stdio and the daemon (Decision 0009 §7).
///
/// Ownership: the stdin reader owns framing; this loop owns everything else.
/// It holds at most one frame read past the last fence, the forwarded
/// requests (up to `admission::MAX_OUTSTANDING` calls including those waiting
/// in the daemon, and 16 non-calls), and the due outcomes.
/// Frames are handled one at a time in arrival order: calls are forwarded as
/// they arrive and non-call requests in order. No ID-bearing outcome is
/// written while handling a frame; every one is decided at a fence, which
/// first handles every frame the client completed before it, then decides
/// each outcome: cancelled -> its original deadline -> written.
struct Relay<'a, W: std::io::Write> {
    workspace: &'a crate::store::topology::WorkspaceIdentity,
    tool_set: crate::mcp::catalog::ToolSet,
    receiver: &'a FrameReceiver,
    stdin: std::sync::Arc<StdinFence>,
    /// The first frame read past the last fence; it is handled next.
    held: Option<(crate::mcp::wire::Frame, u64, Instant)>,
    forwarded: std::collections::BTreeMap<u64, Forwarded>,
    due: std::collections::VecDeque<Due>,
    mode: crate::mcp::session::Mode,
    eof: bool,
    stdout: W,
    daemon: Option<DaemonConnection>,
    generation: u64,
    restart_required: bool,
    /// The last reconnect reached a stopping daemon (#1293).
    stopping: bool,
    /// Connection generations a failed write gave up, not yet recovered (#1456).
    lost_generations: Vec<u64>,
    /// Streams whose backlog overflowed and were told so (#1456).
    overflowed: std::collections::HashSet<u64>,
    connect: Reconnect<'a>,
    attachments:
        std::collections::BTreeMap<std::path::PathBuf, crate::store::topology::WorkspaceIdentity>,
    legacy_init: Option<Vec<u8>>,
    legacy_ready: bool,
    next_relay: u64,
    call_bound: Duration,
    /// MAX_DUE; a fixture may set a smaller cap to reach it.
    max_due: usize,
}

impl<W: std::io::Write> Relay<'_, W> {
    fn connection_failure(&self, value: &serde_json::Value) -> serde_json::Value {
        let code = if self.restart_required {
            protocol::MCP_RESTART_REQUIRED
        } else if self.stopping {
            // The reconnect reached a stopping daemon: the call keeps its own
            // deadline and answers the retryable code instead of waiting (#1293).
            protocol::DAEMON_STOPPING
        } else {
            "daemon_unavailable"
        };
        mcp_failure(value, code, self.workspace, self.tool_set)
    }

    fn next_frame(&mut self) -> Option<(crate::mcp::wire::Frame, u64, Instant)> {
        self.held.take().or_else(|| self.receiver.try_recv().ok())
    }

    /// The earliest instant the loop must act without new input.
    fn next_deadline(&self) -> Option<Instant> {
        self.forwarded
            .values()
            .filter(|request| !request.due && !request.stream)
            .map(|request| request.deadline)
            .min()
    }

    fn write(&mut self, response: &serde_json::Value) -> io::Result<()> {
        crate::mcp::wire::write_response(&mut self.stdout, response)
    }

    /// A due outcome for `value`'s ID.
    fn due_for(
        &self,
        value: &serde_json::Value,
        outcome: DueOutcome,
        deadline: Option<Instant>,
        relay: Option<u64>,
    ) -> Due {
        Due {
            id: value.get("id").cloned().unwrap_or_default(),
            expired: deadline.map(|_| {
                relay_admission_failure(
                    value,
                    admission::Failure::Deadline,
                    self.workspace,
                    self.tool_set,
                )
            }),
            outcome,
            deadline,
            bound: deadline.unwrap_or_else(|| Instant::now() + RELAY_REPLY_BOUND),
            relay,
            trace: deadline
                .and_then(|deadline| mcp_call_trace(value, deadline.checked_sub(self.call_bound)?)),
        }
    }

    /// Queue an outcome for `value`'s ID to be decided at the next fence.
    fn due_response(
        &mut self,
        value: serde_json::Value,
        response: serde_json::Value,
        deadline: Option<Instant>,
    ) {
        let due = self.due_for(&value, DueOutcome::Response(response), deadline, None);
        self.due.push_back(due);
    }

    /// Write one frame under a relay ID, (re)connecting first if needed. A new
    /// connection after a completed legacy handshake replays it first.
    fn send(&mut self, relay: u64, line: &[u8], legacy: bool) -> bool {
        use std::io::Write;
        if self.restart_required {
            return false;
        }
        if self.daemon.is_none() {
            self.generation += 1;
            // A vanished selected root cannot silently attach its successor or
            // prevent recovery of the still-valid launch checkout.
            let attachments: Vec<_> = self
                .attachments
                .values()
                .filter(|identity| identity.verify_readonly().is_ok())
                .map(protocol::McpAttachment::from_identity)
                .collect();
            let mut connection = match (self.connect)(self.generation, &attachments) {
                Ok(connection) => connection,
                Err(error) => {
                    self.restart_required = error
                        .get_ref()
                        .is_some_and(|cause| cause.is::<protocol::McpRestartRequired>());
                    self.stopping = protocol::stopping_error(&error);
                    return false;
                }
            };
            self.stopping = false;
            if let (Some(init), true) = (&self.legacy_init, legacy && self.legacy_ready) {
                let mut setup = format!("{SETUP_RELAY_ID} ").into_bytes();
                setup.extend_from_slice(init);
                setup.extend_from_slice(b"\n");
                setup.extend_from_slice(
                    format!("{SETUP_RELAY_ID} {{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}}\n")
                        .as_bytes(),
                );
                if connection.stream.write_all(&setup).is_err() {
                    return false;
                }
            }
            self.daemon = Some(connection);
        }
        let connection = self.daemon.as_mut().expect("connected");
        let mut framed = format!("{relay} ").into_bytes();
        framed.extend_from_slice(line);
        framed.push(b'\n');
        if connection.stream.write_all(&framed).is_err() {
            if let Some(lost) = self.daemon.take() {
                let _ = lost.stream.shutdown(std::net::Shutdown::Both);
                // The requests still forwarded on it recover at the next turn (#1456).
                self.lost_generations.push(lost.generation);
            }
            return false;
        }
        true
    }

    /// Tell the daemon a request was cancelled, so it stops its worker.
    fn cancel_on_daemon(&mut self, id: &serde_json::Value) {
        use std::io::Write;
        if let Some(connection) = self.daemon.as_mut() {
            let cancel = serde_json::json!({"jsonrpc":"2.0",
                "method":"notifications/cancelled","params":{"requestId":id}});
            let _ = connection
                .stream
                .write_all(format!("{SETUP_RELAY_ID} {cancel}\n").as_bytes());
        }
    }

    /// A cancel removes everything live under its ID: forwarded requests and
    /// every due outcome, including a duplicate-ID refusal.
    fn cancel(&mut self, id: &serde_json::Value) {
        self.forwarded
            .retain(|_, request| request.value.get("id") != Some(id));
        self.due.retain(|due| &due.id != id);
        self.forget_overflow();
        self.cancel_on_daemon(id);
    }

    /// Drop the overflow marker of every stream that is no longer forwarded (#1456): a
    /// stream's marker never outlives it, however it ended.
    fn forget_overflow(&mut self) {
        let forwarded = &self.forwarded;
        self.overflowed
            .retain(|relay| forwarded.contains_key(relay));
    }

    /// Whether an ID is outstanding: forwarded, or waiting for its decision.
    fn outstanding(&self, key: &crate::mcp::wire::IdKey, id: Option<&serde_json::Value>) -> bool {
        self.forwarded
            .values()
            .any(|request| request.key.as_ref() == Some(key))
            || self.due.iter().any(|due| Some(&due.id) == id)
    }

    /// Handle one frame. Only an outcome with no ID is written here.
    fn handle(&mut self, frame: crate::mcp::wire::Frame, accepted: Instant) -> io::Result<()> {
        use crate::mcp::{session, wire};
        let line = match frame {
            wire::Frame::Eof => {
                self.eof = true;
                return Ok(());
            }
            wire::Frame::Oversized => {
                return self
                    .write(&wire::ProtocolError::new(-32600, serde_json::Value::Null).response());
            }
            wire::Frame::Line(line) => line,
        };
        if let Some(id) = cancellation_id(&wire::Frame::Line(line.clone())) {
            self.cancel(&id);
            return Ok(());
        }
        let request = match wire::decode(wire::Frame::Line(line.clone())) {
            Ok(Some(request)) => request,
            Ok(None) => return Ok(()),
            Err(error) => {
                let response = error.response();
                if response["id"].is_null() {
                    return self.write(&response);
                }
                // An ID-bearing protocol error is an outcome for that ID.
                let value = serde_json::json!({"id": response["id"]});
                self.due_response(value, response, None);
                return Ok(());
            }
        };
        let mut value: serde_json::Value = serde_json::from_slice(&line).expect("decoded MCP line");
        if let Some(id) = request.id.clone() {
            value["id"] = id;
        }
        let key = request.key.clone();
        let method = value
            .get("method")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_owned();
        let has_id = value.get("id").is_some();
        if let Some(key) = &key
            && self.outstanding(key, value.get("id"))
        {
            // An outstanding ID cannot be reused.
            let response = wire::ProtocolError::new(-32600, value["id"].clone()).response();
            self.due_response(value, response, None);
            return Ok(());
        }
        let (event, mode) = protocol_event(request, self.mode, self.tool_set);
        self.mode = mode;
        match event {
            session::Event::Error(error) => {
                let response = error.response();
                if has_id {
                    // A refused call, such as one naming no catalog tool, is traced too.
                    let trace = mcp_call_trace(&value, accepted);
                    self.due_response(value, response, None);
                    if let Some(due) = self.due.back_mut() {
                        due.trace = trace;
                    }
                    return Ok(());
                }
                return self.write(&response);
            }
            session::Event::Admitted(admission)
                if matches!(admission.action, session::Action::Unknown) =>
            {
                let response = wire::ProtocolError::new(-32601, admission.id).response();
                self.due_response(value, response, None);
                return Ok(());
            }
            _ => (),
        }
        if method == "initialize" && has_id {
            self.legacy_init = Some(line.clone());
            self.legacy_ready = false;
        }
        if method == "notifications/initialized" && mode == session::Mode::LegacyReady {
            self.legacy_ready = true;
        }
        let call = matches!(method.as_str(), "tools/call" | "prompts/get");
        let stream = method == "events/stream";
        let deadline = call.then(|| accepted + self.call_bound);
        if has_id {
            let calls = self
                .forwarded
                .values()
                .filter(|request| request.call)
                .count();
            let streams = self
                .forwarded
                .values()
                .filter(|request| request.stream)
                .count();
            if stream && streams >= crate::mcp::events::MAX_STREAMS {
                let response = crate::mcp::events::too_many_streams(&value["id"]).response();
                self.due_response(value, response, None);
                return Ok(());
            }
            if call && calls >= admission::MAX_OUTSTANDING {
                // Bound the relay's outstanding requests as well. Only the
                // daemon decides which forwarded calls can start work.
                let response = relay_admission_failure(
                    &value,
                    admission::Failure::RelayOutstandingLimit,
                    self.workspace,
                    self.tool_set,
                );
                self.due_response(value, response, deadline);
                return Ok(());
            }
            if !call
                && !stream
                && self.forwarded.len() - calls - streams >= RELAY_OUTSTANDING_REQUESTS
            {
                let response = serde_json::json!({"jsonrpc":"2.0","id":value["id"],"error":{
                    "code":-32000,"message":format!(
                        "Too many outstanding requests on this connection (limit {RELAY_OUTSTANDING_REQUESTS})"),
                    "data":{"code":"too_many_requests"}}});
                self.due_response(value, response, None);
                return Ok(());
            }
            if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                // Its deadline passed before it could be forwarded.
                let response = relay_admission_failure(
                    &value,
                    admission::Failure::Deadline,
                    self.workspace,
                    self.tool_set,
                );
                self.due_response(value, response, deadline);
                return Ok(());
            }
        }
        let relay = self.next_relay;
        self.next_relay += 1;
        // A completed handshake is replayed only before later requests.
        let legacy = method != "initialize";
        let selection = explicit_selection(&value, self.tool_set);
        let connected = self.daemon.is_some();
        let mut sent = self.send(relay, &line, legacy);
        if !sent && connected {
            // The connection broke on write: the request was not delivered,
            // so it is tried once on a new connection.
            sent = self.send(relay, &line, legacy);
        }
        if !has_id {
            // A notification: nothing to decide.
            return Ok(());
        }
        if sent {
            self.forwarded.insert(
                relay,
                Forwarded {
                    value,
                    line,
                    key,
                    call,
                    deadline: deadline.unwrap_or_else(|| Instant::now() + RELAY_REPLY_BOUND),
                    retried: !connected,
                    selection,
                    due: false,
                    stream,
                    generation: self.generation,
                },
            );
        } else {
            let response = self.connection_failure(&value);
            self.due_response(value, response, deadline);
        }
        Ok(())
    }

    /// Take daemon replies and a broken connection into due outcomes.
    fn collect_replies(
        &mut self,
        replies: &std::sync::mpsc::Receiver<DaemonReply>,
    ) -> io::Result<()> {
        while let Ok((generation, reply)) = replies.try_recv() {
            if reply.is_ok() && self.daemon.as_ref().map(|d| d.generation) != Some(generation) {
                continue;
            }
            match reply {
                Ok((SETUP_RELAY_ID, _)) => {}
                Ok((relay, line)) => {
                    let Some(request) = self.forwarded.get_mut(&relay) else {
                        // Cancelled: never written.
                        continue;
                    };
                    if request.due {
                        // Decided at its deadline: a late reply is dropped.
                        continue;
                    }
                    let reply = serde_json::from_slice::<serde_json::Value>(&line).ok();
                    if request.stream
                        && reply
                            .as_ref()
                            .is_some_and(|reply| reply.get("id").is_none())
                    {
                        // A push notification: the stream stays open (#1456).
                        let value = request.value.clone();
                        self.notify(relay, &value, line);
                        continue;
                    }
                    let id_matches = reply
                        .as_ref()
                        .is_some_and(|reply| reply.get("id") == request.value.get("id"));
                    if !id_matches {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "daemon MCP reply ID mismatch",
                        ));
                    }
                    if let Some(selection) = request.selection.take()
                        && selection.root != self.workspace.root
                        && reply.as_ref().is_some_and(|reply| {
                            reply
                                .pointer("/result/structuredContent/error/code")
                                .and_then(|code| code.as_str())
                                != Some("checkout_capacity")
                                && reply
                                    .pointer("/result/structuredContent/workspace")
                                    .and_then(|path| path.as_str())
                                    == selection.root.to_str()
                        })
                        && let Ok(selection) = selection.attach_existing_marker_readonly()
                    {
                        self.attachments.insert(selection.root.clone(), selection);
                    }
                    request.due = true;
                    let deadline = request.call.then_some(request.deadline);
                    let value = request.value.clone();
                    let due = self.due_for(&value, DueOutcome::Reply(line), deadline, Some(relay));
                    crate::testing::phase_hook("relay_before_write")?;
                    self.due.push_back(due);
                }
                Err(error) => {
                    // Never replay a truncated reply's request or one already
                    // replayed; nothing is replayed after end of input.
                    let partial = error.kind() == io::ErrorKind::InvalidData;
                    self.lost(generation, partial);
                }
            }
        }
        Ok(())
    }

    /// The daemon connection of `generation` is gone (#1456): its reader reported an error, a
    /// write on it failed, or a reply on it is overdue. Every request still forwarded on it,
    /// streams included, takes the one recovery transition: a stream is told events may have
    /// been missed, then each request is sent again once on a new connection, or answered as
    /// a failed forward.
    fn lost(&mut self, generation: u64, partial: bool) {
        if self
            .daemon
            .as_ref()
            .is_some_and(|daemon| daemon.generation == generation)
            && let Some(lost) = self.daemon.take()
        {
            let _ = lost.stream.shutdown(std::net::Shutdown::Both);
        }
        let waiting: Vec<u64> = self
            .forwarded
            .iter()
            .filter(|(_, request)| !request.due && request.generation == generation)
            .map(|(relay, _)| *relay)
            .collect();
        for relay in waiting {
            // The backlog it overflowed belonged to the lost connection.
            self.overflowed.remove(&relay);
            if self.forwarded[&relay].stream {
                // Events published while no daemon was connected are lost: say
                // so before the stream is reopened or ended (#1456).
                let value = self.forwarded[&relay].value.clone();
                let error = crate::mcp::events::error(
                    &value["id"],
                    "daemon_unavailable",
                    serde_json::json!({"retryable":true}),
                );
                let line = serde_json::to_vec(&error).expect("notification");
                let due = self.due_for(&value, DueOutcome::Notification(line), None, None);
                self.due.push_back(due);
            }
            let (line, retried, method_initialize) = {
                let request = &self.forwarded[&relay];
                (
                    request.line.clone(),
                    request.retried,
                    request.value.get("method").and_then(|v| v.as_str()) == Some("initialize"),
                )
            };
            if !partial && !retried && !self.eof && self.send(relay, &line, !method_initialize) {
                let current = self.generation;
                let request = self.forwarded.get_mut(&relay).expect("forwarded");
                request.retried = true;
                request.generation = current;
                continue;
            }
            let request = self.forwarded.get_mut(&relay).expect("forwarded");
            request.due = true;
            let deadline = request.call.then_some(request.deadline);
            let value = request.value.clone();
            let response = self.connection_failure(&value);
            let due = self.due_for(
                &value,
                DueOutcome::Response(response),
                deadline,
                Some(relay),
            );
            self.due.push_back(due);
        }
    }

    /// Queue a stream's notification, within its backlog (#1456). While a slow client leaves
    /// [`STREAM_BACKLOG`] of a stream's notifications undecided, later ones are dropped, and
    /// the stream is told once, after its backlog, that events were dropped.
    fn notify(&mut self, relay: u64, value: &serde_json::Value, line: Vec<u8>) {
        let id = value.get("id").cloned().unwrap_or_default();
        let pending = self
            .due
            .iter()
            .filter(|due| matches!(due.outcome, DueOutcome::Notification(_)) && due.id == id)
            .count();
        if pending == 0 {
            self.overflowed.remove(&relay);
        }
        if pending < STREAM_BACKLOG {
            let due = self.due_for(value, DueOutcome::Notification(line), None, None);
            self.due.push_back(due);
        } else if self.overflowed.insert(relay) {
            let error = crate::mcp::events::error(
                &id,
                "events_dropped",
                serde_json::json!({"retryable":true}),
            );
            let line = serde_json::to_vec(&error).expect("notification");
            let due = self.due_for(value, DueOutcome::Notification(line), None, None);
            self.due.push_back(due);
        }
    }

    /// Outcomes due, not counting stream notifications: those have their own bound, and never
    /// stop a fence from reading a queued cancel.
    fn outcomes_due(&self) -> usize {
        self.due
            .iter()
            .filter(|due| !matches!(due.outcome, DueOutcome::Notification(_)))
            .count()
    }

    /// Recover every connection a failed write gave up since the last turn.
    fn recover(&mut self) {
        while let Some(generation) = self.lost_generations.pop() {
            self.lost(generation, false);
        }
    }

    /// Calls past the strict client-facing deadline, and non-call replies
    /// overdue from the daemon, become due outcomes.
    fn overdue(&mut self) {
        let now = Instant::now();
        let late: Vec<u64> = self
            .forwarded
            .iter()
            .filter(|(_, request)| !request.due && !request.stream && request.deadline <= now)
            .map(|(relay, _)| *relay)
            .collect();
        for relay in late {
            let request = self.forwarded.get_mut(&relay).expect("forwarded");
            request.due = true;
            let value = request.value.clone();
            let due = if request.call {
                let deadline = request.deadline;
                self.due_for(&value, DueOutcome::Expired, Some(deadline), Some(relay))
            } else {
                // A non-call reply is overdue: the connection is broken.
                if let Some(lost) = self.daemon.take() {
                    let _ = lost.stream.shutdown(std::net::Shutdown::Both);
                    self.lost_generations.push(lost.generation);
                }
                let response = self.connection_failure(&value);
                self.due_for(&value, DueOutcome::Response(response), None, Some(relay))
            };
            self.due.push_back(due);
        }
    }

    /// The decision point (#127): handle every frame the client completed
    /// before now, deferring the first later one. Ends by the earliest due
    /// bound. With MAX_DUE outcomes due no more input is read, so a fence
    /// that cannot settle before its bound reports Unknown.
    fn fence(&mut self) -> io::Result<Fence> {
        let bound = self
            .due
            .iter()
            .map(|due| due.bound)
            .min()
            .unwrap_or_else(|| Instant::now() + RELAY_REPLY_BOUND);
        let Some(written) = self.stdin.written() else {
            return Ok(Fence::Unknown);
        };
        loop {
            // Sampled first: frames within `written` sent before this pass
            // are then all in the channel for it.
            let settled = self.stdin.settled(written);
            let mut later = false;
            let mut exhausted = false;
            while self.outcomes_due() < self.max_due {
                match self.next_frame() {
                    Some((frame, end, accepted)) if end > written => {
                        self.held = Some((frame, end, accepted));
                        later = true;
                        break;
                    }
                    Some((frame, _, accepted)) => {
                        self.handle(frame, accepted)?;
                        if self.eof {
                            return Ok(Fence::Settled);
                        }
                    }
                    None => {
                        exhausted = true;
                        break;
                    }
                }
            }
            // A deferred later frame proves every earlier frame was handled.
            if later || (settled && exhausted) {
                return Ok(Fence::Settled);
            }
            if Instant::now() >= bound {
                return Ok(Fence::Unknown);
            }
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// Decide the due outcomes after a fence: end of input cancels them all;
    /// an unsettled fence makes those at their bound outcome_unknown (the rest
    /// wait for the next fence); otherwise cancelled -> deadline -> written.
    fn decide(&mut self, fence: Fence) -> io::Result<()> {
        let now = Instant::now();
        for mut due in std::mem::take(&mut self.due) {
            if let DueOutcome::Notification(line) = &due.outcome {
                // A notification is never an outcome: it is written while its stream is open
                // at the decision, and is otherwise dropped, never answered as unknown.
                if self.eof {
                    continue;
                }
                if fence == Fence::Unknown {
                    if due.bound > now {
                        self.due.push_back(due);
                    }
                    continue;
                }
                let open = self
                    .forwarded
                    .values()
                    .any(|request| request.stream && request.value.get("id") == Some(&due.id));
                if open {
                    let mut out = line.clone();
                    out.push(b'\n');
                    self.stdout.write_all(&out)?;
                    self.stdout.flush()?;
                }
                continue;
            }
            if self.eof {
                if let Some(relay) = due.relay {
                    self.forwarded.remove(&relay);
                }
                if let Some(trace) = due.trace {
                    trace.cancelled();
                }
                continue;
            }
            if fence == Fence::Unknown && due.bound > now {
                self.due.push_back(due);
                continue;
            }
            if let Some(relay) = due.relay {
                self.forwarded.remove(&relay);
            }
            // A traced call's span ends with the outcome written for it, after the write.
            let trace = due.trace.take();
            if fence == Fence::Unknown {
                let unknown = mcp_failure(
                    &serde_json::json!({"id": due.id}),
                    "outcome_unknown",
                    self.workspace,
                    self.tool_set,
                );
                self.write(&unknown)?;
                if let Some(trace) = trace {
                    trace.answered_value(&unknown);
                }
                continue;
            }
            match due.outcome {
                DueOutcome::Reply(line) => {
                    crate::testing::phase_hook("relay_after_settle")?;
                    // The send decision: a call's deadline is checked after
                    // settling, so settling past it never yields success.
                    let late = due
                        .deadline
                        .is_some_and(|deadline| Instant::now() >= deadline);
                    if let (true, Some(expired)) = (late, &due.expired) {
                        self.write(expired)?;
                        if let Some(trace) = trace {
                            trace.answered_value(expired);
                        }
                    } else {
                        crate::testing::phase_hook("relay_after_decision")?;
                        // The daemon's exact line, under the client's ID.
                        let mut out = line;
                        out.push(b'\n');
                        self.stdout.write_all(&out)?;
                        self.stdout.flush()?;
                        if let Some(trace) = trace {
                            trace.answered_line(&out[..out.len() - 1]);
                        }
                    }
                }
                DueOutcome::Response(response) => {
                    let late = due
                        .deadline
                        .is_some_and(|deadline| Instant::now() >= deadline);
                    let written = match (late, &due.expired) {
                        (true, Some(expired)) => expired,
                        _ => &response,
                    };
                    self.write(written)?;
                    if let Some(trace) = trace {
                        trace.answered_value(written);
                    }
                }
                DueOutcome::Notification(_) => unreachable!("decided above"),
                DueOutcome::Expired => {
                    if let Some(expired) = &due.expired {
                        self.write(expired)?;
                        if let Some(trace) = trace {
                            trace.answered_value(expired);
                        }
                    }
                    // Stop the daemon's worker; its late reply is dropped.
                    let id = due.id.clone();
                    self.cancel_on_daemon(&id);
                }
            }
        }
        self.forget_overflow();
        Ok(())
    }

    /// One turn of the loop: decide what is due at a fence, else handle the
    /// next frame. Returns false when there is nothing to do but wait.
    fn turn(&mut self) -> io::Result<bool> {
        self.overdue();
        self.recover();
        if !self.due.is_empty() {
            let fence = self.fence()?;
            self.decide(fence)?;
            return Ok(true);
        }
        match self.next_frame() {
            Some((frame, _, accepted)) => {
                self.handle(frame, accepted)?;
                Ok(true)
            }
            None => Ok(false),
        }
    }
}

/// The relay between the agent's stdio and the daemon (Decision 0009 §7). It
/// forwards each request at once under its own relay ID, decides each outcome
/// per client ID at a #127 fence, owns the strict client-facing call deadline,
/// and replays an interrupted read once.
pub fn relay_stdio(
    stream: UnixStream,
    workspace: &crate::store::topology::WorkspaceIdentity,
    schemas: crate::mcp::catalog::OutputSchemas,
    tool_set: crate::mcp::catalog::ToolSet,
    text_results: bool,
    stdout: impl io::Write,
    mut reconnect: impl FnMut(Instant) -> io::Result<UnixStream>,
) -> io::Result<()> {
    let doorbell = std::sync::Arc::new(Doorbell::default());
    let (receiver, stdin) = spawn_ringing_frame_reader(0, Some(doorbell.clone()))?;
    let (reply_sender, replies) = std::sync::mpsc::sync_channel::<DaemonReply>(REPLY_CHANNEL);
    let open = {
        let doorbell = doorbell.clone();
        move |stream: io::Result<UnixStream>,
              generation: u64,
              attachments: &[protocol::McpAttachment],
              deadline: Instant|
              -> io::Result<DaemonConnection> {
            let stream = attach_mcp(
                stream?,
                workspace,
                schemas,
                tool_set,
                text_results,
                attachments,
                deadline,
            )?;
            stream.set_read_timeout(None)?;
            spawn_reply_reader(&stream, generation, reply_sender.clone(), doorbell.clone())?;
            Ok(DaemonConnection { stream, generation })
        }
    };
    // The launch attach waits out an explicit daemon stop (#1293), bounded,
    // then reaches the successor; any other failure is typed, never a raw
    // I/O error such as a read timeout's EAGAIN.
    let mut attached = open(Ok(stream), 0, &[], Instant::now() + ATTACH_TIMEOUT);
    let mut stop_wait: Option<StopWait> = None;
    loop {
        let waiting = match &attached {
            Err(error) if protocol::stopping_error(error) => true,
            Err(error) => {
                stop_wait.is_some()
                    && !error
                        .get_ref()
                        .is_some_and(|cause| cause.is::<protocol::McpRestartRequired>())
            }
            Ok(_) => false,
        };
        if !waiting
            || !stop_wait
                .get_or_insert_with(|| StopWait::new(mcp_stop_wait()))
                .pause(&mut |_| {})
        {
            break;
        }
        // Each attempt draws its connect and its attach from the wait's one
        // absolute deadline, never a fresh budget per phase.
        let wait = stop_wait.as_ref().expect("waiting");
        let connected = reconnect(wait.deadline().min(Instant::now() + ATTACH_TIMEOUT));
        let deadline = wait.deadline().min(Instant::now() + ATTACH_TIMEOUT);
        attached = open(connected, 0, &[], deadline);
    }
    let (first, restart_required) = match attached {
        Ok(first) => (Some(first), false),
        Err(error)
            if error
                .get_ref()
                .is_some_and(|cause| cause.is::<protocol::McpRestartRequired>()) =>
        {
            (None, true)
        }
        // The daemon's own typed answer (for example `root_changed`), or the stop.
        Err(error) if error.kind() == io::ErrorKind::Other => return Err(error),
        Err(error) => {
            return Err(io::Error::other(match error.kind() {
                io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => {
                    "daemon_unavailable: the daemon did not answer the MCP attach in time"
                }
                _ => "daemon_unavailable: the MCP attach failed",
            }));
        }
    };
    let mut relay = Relay {
        workspace,
        tool_set,
        receiver: &receiver,
        stdin,
        held: None,
        forwarded: Default::default(),
        due: Default::default(),
        mode: crate::mcp::session::Mode::Unselected,
        eof: false,
        stdout,
        daemon: first,
        generation: 0,
        restart_required,
        stopping: false,
        lost_generations: Vec::new(),
        overflowed: Default::default(),
        connect: Box::new(move |generation, attachments| {
            let connected = reconnect(Instant::now() + ATTACH_TIMEOUT);
            open(
                connected,
                generation,
                attachments,
                Instant::now() + ATTACH_TIMEOUT,
            )
        }),
        attachments: Default::default(),
        legacy_init: None,
        legacy_ready: false,
        next_relay: SETUP_RELAY_ID + 1,
        call_bound: relay_call_bound(),
        max_due: MAX_DUE,
    };
    loop {
        relay.collect_replies(&replies)?;
        let progressed = relay.turn()?;
        if relay.eof && relay.due.is_empty() {
            break;
        }
        if !progressed {
            doorbell.wait(relay.next_deadline());
        }
    }
    if let Some(connection) = relay.daemon.take() {
        let _ = connection.stream.shutdown(std::net::Shutdown::Write);
    }
    Ok(())
}

/// The span of a `tools/call` or `prompts/get` accepted at `accepted`, named only by the
/// catalog's own spelling of its tool or prompt (#1442). None when telemetry is off.
fn mcp_call_trace(
    request: &serde_json::Value,
    accepted: Instant,
) -> Option<crate::telemetry::McpCall> {
    if !crate::telemetry::enabled() {
        return None;
    }
    let method = match request.get("method").and_then(serde_json::Value::as_str)? {
        "tools/call" => "tools/call",
        "prompts/get" => "prompts/get",
        _ => return None,
    };
    let name = request
        .pointer("/params/name")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let target = crate::mcp::tools::known_name(name).unwrap_or("unknown");
    crate::telemetry::McpCall::start(method, target, accepted)
}

fn cancellation_id(frame: &crate::mcp::wire::Frame) -> Option<serde_json::Value> {
    use crate::mcp::wire::{self, Frame};
    let Frame::Line(line) = frame else {
        return None;
    };
    let request = wire::decode(Frame::Line(line.clone())).ok()??;
    if request.id.is_some() || request.method != "notifications/cancelled" {
        return None;
    }
    let params = request.params?.as_object()?.clone();
    if !params
        .keys()
        .all(|key| key == "requestId" || key == "reason" || key == "_meta")
        || params.get("reason").is_some_and(|value| !value.is_string())
        || params.get("_meta").is_some_and(|value| !value.is_object())
    {
        return None;
    }
    match params.get("requestId")? {
        serde_json::Value::String(text) if wire::compact_string_token_len(text) <= 256 => {
            Some(serde_json::Value::String(text.clone()))
        }
        serde_json::Value::Number(number) => {
            wire::exact_safe_integer(&number.to_string()).map(serde_json::Value::from)
        }
        _ => None,
    }
}

#[cfg(test)]
mod cancellation_tests {
    use super::cancellation_id;
    use crate::mcp::wire::Frame;

    fn cancel(params: &str) -> Option<serde_json::Value> {
        let line =
            format!(r#"{{"jsonrpc":"2.0","method":"notifications/cancelled","params":{params}}}"#);
        cancellation_id(&Frame::Line(line.into_bytes()))
    }

    /// #1288: a cancellation may carry an object `_meta`, which is ignored.
    /// #1293 review: a stop wait's deadline that has passed stops the attempt before it
    /// connects or writes, so not even a mutation is sent after the bound.
    #[test]
    fn an_expired_deadline_neither_connects_nor_writes() {
        use super::*;
        use std::sync::atomic::{AtomicBool, Ordering};
        let request = Request {
            id: 7,
            operation: "index".into(),
            payload: serde_json::json!({}),
        };
        let (client, mut peer) = UnixStream::pair().unwrap();
        let mut client = Some(client);
        let connected = AtomicBool::new(false);
        let deadline = Instant::now() - Duration::from_millis(1);
        let result = call_until(
            &request,
            false,
            || {
                connected.store(true, Ordering::SeqCst);
                client
                    .take()
                    .ok_or_else(|| io::Error::other("one connection"))
            },
            Some(deadline),
        );
        assert_eq!(result.unwrap_err(), CallError::DaemonUnavailable);
        assert!(
            !connected.load(Ordering::SeqCst),
            "connected after the deadline"
        );
        // Nothing reached the peer: its end reads nothing, not a request.
        peer.set_nonblocking(true).unwrap();
        let mut byte = [0];
        assert!(
            std::io::Read::read(&mut peer, &mut byte)
                .is_err_and(|error| error.kind() == io::ErrorKind::WouldBlock),
            "a request was written after the deadline"
        );
    }

    /// #1293 review: a reconnect inside a stop wait runs on the wait's owning deadline. A
    /// start that returns after it (the single blocking call may finish) cannot lead to an
    /// accepted connection.
    #[test]
    fn a_connection_after_a_delayed_start_past_the_deadline_is_refused() {
        use super::*;
        let dir = tempfile::Builder::new()
            .prefix("t1293-")
            .tempdir_in("/tmp")
            .unwrap();
        let socket = dir.path().join("daemon.sock");
        let deadline = Instant::now() + Duration::from_millis(100);
        let mut listener = None;
        let result = connect_or_start_until(
            &socket,
            || {
                // A slow start: it returns only once the deadline has passed.
                crate::testing::wait_until("the deadline passes", || Instant::now() > deadline);
                listener = Some(std::os::unix::net::UnixListener::bind(&socket)?);
                Ok(StartOutcome::Started)
            },
            deadline,
        );
        assert!(listener.is_some(), "the delayed start ran");
        assert!(
            result.is_err(),
            "a connection made after the deadline was accepted"
        );
    }

    /// #1293 review: a second `daemon stop` waiting for a stop under way reports a failed
    /// probe as a typed failure, never as an observed release.
    #[test]
    fn a_failed_probe_of_a_stopping_owner_is_not_a_release() {
        use super::*;
        let dir = tempfile::Builder::new()
            .prefix("t1293-")
            .tempdir_in("/tmp")
            .unwrap();
        let socket = dir.path().join("daemon.sock");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let closer = std::thread::spawn(move || {
            // Accept the probe and close without an answer.
            drop(crate::testing::accept_within_backstop(&listener));
        });
        let mut wait = StopWait::new(crate::testing::HANG_BACKSTOP);
        let result = wait_for_stopping_owner(&socket, &mut wait, &mut |_| {});
        closer.join().unwrap();
        let error = result.expect_err("a failed probe was taken for a release");
        assert!(
            error.to_string().starts_with("daemon_unavailable"),
            "{error}"
        );
    }

    /// #1293 review: the probes run on the wait's owning deadline; a probe the owner never
    /// answers ends the wait typed `daemon_stopping` at the deadline, not as a release.
    #[test]
    fn a_second_stop_wait_ends_typed_at_its_deadline() {
        use super::*;
        let dir = tempfile::Builder::new()
            .prefix("t1293-")
            .tempdir_in("/tmp")
            .unwrap();
        let socket = dir.path().join("daemon.sock");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let (done, finished) = std::sync::mpsc::channel::<()>();
        let holder = std::thread::spawn(move || {
            // Accept the probe and hold it unanswered until the wait has ended.
            let _held = crate::testing::accept_within_backstop(&listener);
            let _ = finished.recv_timeout(crate::testing::HANG_BACKSTOP);
        });
        let mut wait = StopWait::new(Duration::from_millis(200));
        let result = wait_for_stopping_owner(&socket, &mut wait, &mut |_| {});
        done.send(()).unwrap();
        holder.join().unwrap();
        let error = result.expect_err("an unanswered probe was taken for a release");
        assert!(protocol::stopping_error(&error), "{error}");
    }

    #[test]
    fn a_cancellation_with_meta_names_its_request() {
        assert_eq!(cancel(r#"{"requestId":3}"#), Some(serde_json::json!(3)));
        assert_eq!(
            cancel(r#"{"requestId":"a","reason":"r","_meta":{"progressToken":"x"}}"#),
            Some(serde_json::json!("a"))
        );
        assert_eq!(
            cancel(r#"{"requestId":3,"_meta":{}}"#),
            Some(serde_json::json!(3))
        );
        assert_eq!(cancel(r#"{"requestId":3,"_meta":"x"}"#), None);
        assert_eq!(cancel(r#"{"requestId":3,"extra":1}"#), None);
    }
}

#[cfg(test)]
mod stdin_fence_tests {
    use super::*;
    use crate::mcp::wire::Frame;

    /// A pipe that child processes spawned by concurrent tests cannot inherit:
    /// an inherited write end would hold off EOF after the test closes it.
    pub(super) fn pipe() -> [libc::c_int; 2] {
        let mut fds = [0; 2];
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        for fd in fds {
            assert_eq!(
                unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) },
                0
            );
        }
        fds
    }
    fn write_line(fd: libc::c_int, line: &str) {
        assert_eq!(
            unsafe { libc::write(fd, line.as_ptr().cast(), line.len()) },
            line.len() as isize
        );
    }

    #[test]
    fn every_frame_written_before_the_decision_point_is_delivered() {
        let fds = pipe();
        let (frames, fence) = spawn_frame_reader(fds[0]).unwrap();
        for n in 0..50 {
            let line = format!("{{\"n\":{n}}}\n");
            write_line(fds[1], &line);
            let written = fence.written().unwrap();
            let deadline = Instant::now() + crate::testing::HANG_BACKSTOP;
            while !fence.settled(written) {
                assert!(Instant::now() < deadline, "input never settled");
                thread::sleep(Duration::from_millis(1));
            }
            // Settled through the decision point: the frame is already sent.
            match frames.try_recv() {
                Ok((Frame::Line(bytes), _, _)) => assert_eq!(bytes, line.trim_end().as_bytes()),
                other => panic!("frame {n} not delivered when settled: {other:?}"),
            }
        }
        unsafe { libc::close(fds[1]) };
        assert!(matches!(
            frames.recv_timeout(crate::testing::HANG_BACKSTOP),
            Ok((Frame::Eof, _, _))
        ));
        let deadline = Instant::now() + crate::testing::HANG_BACKSTOP;
        while !fence.settled(u64::MAX) {
            assert!(Instant::now() < deadline, "a closed reader is settled");
            thread::sleep(Duration::from_millis(1));
        }
        unsafe { libc::close(fds[0]) };
    }

    #[test]
    fn later_input_cannot_extend_the_wait() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let fds = pipe();
        let (frames, fence) = spawn_frame_reader(fds[0]).unwrap();
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let writer = {
            let stop = stop.clone();
            let fd = fds[1];
            thread::spawn(move || {
                while !stop.load(Ordering::Acquire) {
                    write_line(fd, "{\"flood\":true}\n");
                }
            })
        };
        thread::sleep(Duration::from_millis(20));
        let written = fence.written().unwrap();
        let deadline = Instant::now() + crate::testing::HANG_BACKSTOP;
        while !fence.settled(written) {
            while frames.try_recv().is_ok() {}
            assert!(
                Instant::now() < deadline,
                "a continuous caller stalled the fence"
            );
            thread::sleep(Duration::from_millis(1));
        }
        stop.store(true, Ordering::Release);
        // Unblock a writer stuck on a full pipe, then let it see `stop`.
        while !writer.is_finished() {
            while frames.try_recv().is_ok() {}
            thread::sleep(Duration::from_millis(1));
        }
        unsafe { libc::close(fds[1]) };
        while !matches!(frames.recv(), Ok((Frame::Eof, _, _)) | Err(_)) {}
        unsafe { libc::close(fds[0]) };
    }
}

#[cfg(test)]
mod reply_gate_tests {
    use super::*;
    use serde_json::{Value, json};
    use std::sync::atomic::{AtomicBool, Ordering};

    struct Fixture {
        _temp: tempfile::TempDir,
        workspace: crate::store::topology::WorkspaceIdentity,
        fds: [libc::c_int; 2],
        frames: FrameReceiver,
        fence: std::sync::Arc<StdinFence>,
    }
    impl Fixture {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().join("checkout");
            std::fs::create_dir_all(root.join(".git")).unwrap();
            let workspace =
                crate::store::topology::WorkspaceIdentity::discover_unattached(Some(&root), &root)
                    .unwrap();
            let fds = super::stdin_fence_tests::pipe();
            let (frames, fence) = spawn_frame_reader(fds[0]).unwrap();
            Self {
                _temp: temp,
                workspace,
                fds,
                frames,
                fence,
            }
        }
        fn write(&self, line: &str) {
            assert_eq!(
                unsafe { libc::write(self.fds[1], line.as_ptr().cast(), line.len()) },
                line.len() as isize
            );
        }
        /// A relay with no daemon over `frames`.
        fn relay_on<'a>(&'a self, frames: &'a FrameReceiver) -> Relay<'a, Vec<u8>> {
            Relay {
                workspace: &self.workspace,
                tool_set: Default::default(),
                receiver: frames,
                stdin: self.fence.clone(),
                held: None,
                forwarded: Default::default(),
                due: Default::default(),
                mode: crate::mcp::session::Mode::Unselected,
                eof: false,
                stdout: Vec::new(),
                daemon: None,
                generation: 0,
                restart_required: false,
                stopping: false,
                lost_generations: Vec::new(),
                overflowed: Default::default(),
                connect: Box::new(|_, _| Err(io::Error::other("no daemon in this fixture"))),
                attachments: Default::default(),
                legacy_init: None,
                legacy_ready: false,
                next_relay: 1,
                call_bound: relay_call_bound(),
                max_due: MAX_DUE,
            }
        }
        /// Run the fence for a forwarded request "A" whose reply is due.
        fn gate(&self) -> ReplyGate {
            self.gate_on(&self.frames).0
        }
        /// The gate's decision and the frame it deferred, if any.
        fn gate_on(
            &self,
            frames: &FrameReceiver,
        ) -> (ReplyGate, Option<(crate::mcp::wire::Frame, u64, Instant)>) {
            self.gate_until(frames, Instant::now() + RELAY_REPLY_BOUND)
        }
        /// As `gate_on`, settling only until `bound`.
        fn gate_until(
            &self,
            frames: &FrameReceiver,
            bound: Instant,
        ) -> (ReplyGate, Option<(crate::mcp::wire::Frame, u64, Instant)>) {
            let mut relay = self.relay_on(frames);
            let value = json!({"jsonrpc":"2.0","id":"A","method":"tools/list"});
            relay.forwarded.insert(
                1,
                Forwarded {
                    value: value.clone(),
                    line: Vec::new(),
                    key: Some(crate::mcp::wire::IdKey::String("A".into())),
                    call: false,
                    deadline: bound,
                    retried: true,
                    selection: None,
                    due: true,
                    stream: false,
                    generation: 0,
                },
            );
            let mut due = relay.due_for(
                &value,
                DueOutcome::Reply(b"{\"jsonrpc\":\"2.0\",\"id\":\"A\",\"result\":{}}".to_vec()),
                None,
                Some(1),
            );
            due.bound = bound;
            relay.due.push_back(due);
            let fence = relay.fence().unwrap();
            let gate = if relay.eof || !relay.due.iter().any(|due| due.id == "A") {
                ReplyGate::Cancelled
            } else if fence == Fence::Unknown {
                ReplyGate::Unknown
            } else {
                ReplyGate::Write
            };
            (gate, relay.held.take())
        }
    }
    /// What the fence allows for the due reply to "A".
    #[derive(Debug)]
    enum ReplyGate {
        Write,
        Cancelled,
        Unknown,
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            // Close the write end first and let the reader reach EOF. Closing a
            // descriptor its reader still polls would let a later fixture's
            // pipe reuse the number and be read by this stale reader.
            if self.fds[1] >= 0 {
                unsafe { libc::close(self.fds[1]) };
            }
            let deadline = Instant::now() + crate::testing::HANG_BACKSTOP;
            while !self.fence.closed.load(Ordering::SeqCst) && Instant::now() < deadline {
                while self.frames.try_recv().is_ok() {}
                thread::sleep(Duration::from_millis(1));
            }
            unsafe { libc::close(self.fds[0]) };
        }
    }
    const CANCEL_A: &str = "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/cancelled\",\"params\":{\"requestId\":\"A\"}}\n";

    /// Run a no-daemon relay over everything written until it is decided.
    fn run_to_quiet(relay: &mut Relay<'_, Vec<u8>>) {
        let deadline = Instant::now() + crate::testing::HANG_BACKSTOP;
        loop {
            // Sampled before the turn: a turn that then finds nothing proves
            // every frame written so far was handled.
            let settled = relay.stdin.settled(relay.stdin.written().unwrap());
            let progressed = relay.turn().unwrap();
            assert!(
                relay.due.len() <= MAX_DUE,
                "due outcomes exceeded their bound"
            );
            if !progressed && relay.due.is_empty() && settled {
                break;
            }
            assert!(Instant::now() < deadline, "the relay never settled");
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn mismatched_daemon_requires_restart_without_forwarding_or_repeated_attach() {
        let fixture = Fixture::new();
        let mut relay = fixture.relay_on(&fixture.frames);
        let attempts = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let observed = attempts.clone();
        relay.connect = Box::new(move |_, _| {
            observed.fetch_add(1, Ordering::SeqCst);
            Err(io::Error::other(protocol::McpRestartRequired))
        });
        for id in [1, 2] {
            let value = json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
                "params":{"name":"trellis_workspace_describe","arguments":{"schemaVersion":1},
                "_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28",
                    "io.modelcontextprotocol/clientCapabilities":{}}}});
            relay
                .handle(
                    crate::mcp::wire::Frame::Line(serde_json::to_vec(&value).unwrap()),
                    Instant::now(),
                )
                .unwrap();
            let fence = relay.fence().unwrap();
            relay.decide(fence).unwrap();
        }
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
        assert!(relay.forwarded.is_empty());
        let responses: Vec<Value> = std::str::from_utf8(&relay.stdout)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(responses.len(), 2);
        for response in responses {
            assert_eq!(
                response["error"]["data"]["code"],
                protocol::MCP_RESTART_REQUIRED
            );
            assert_eq!(response["error"]["data"]["retryable"], false);
            assert!(response.get("result").is_none());
        }
    }

    #[test]
    fn attach_rejects_missing_or_changed_daemon_identity_before_mcp_frames() {
        for identity in [
            None,
            Some(json!("different")),
            Some(json!(protocol::mcp_identity())),
        ] {
            let fixture = Fixture::new();
            let (client, mut daemon) = UnixStream::pair().unwrap();
            let expected = identity
                .as_ref()
                .is_some_and(|value| value == protocol::mcp_identity());
            let (release, released) = std::sync::mpsc::sync_channel(1);
            let server = std::thread::spawn(move || {
                let request: Request = protocol::read_frame(&mut daemon).unwrap();
                assert_eq!(request.payload["mcpIdentity"], protocol::mcp_identity());
                assert_eq!(request.payload["fullOutputSchemas"], false);
                assert_eq!(request.payload["toolSet"], "default");
                assert_eq!(request.payload["textResults"], true);
                let mut payload = json!({"result":true});
                if let Some(identity) = identity {
                    payload["mcpIdentity"] = identity;
                }
                protocol::write_frame(
                    &mut daemon,
                    &Reply {
                        id: request.id,
                        payload,
                    },
                )
                .unwrap();
                released
                    .recv_timeout(crate::testing::HANG_BACKSTOP)
                    .unwrap();
            });
            let result = attach_mcp(
                client,
                &fixture.workspace,
                crate::mcp::catalog::OutputSchemas::Envelope,
                Default::default(),
                true,
                &[],
                Instant::now() + ATTACH_TIMEOUT,
            );
            if expected {
                assert!(result.is_ok(), "{result:?}");
            } else {
                let error = result.unwrap_err();
                assert!(
                    error
                        .get_ref()
                        .unwrap()
                        .is::<protocol::McpRestartRequired>()
                );
            }
            release.send(()).unwrap();
            server.join().unwrap();
        }
    }

    fn list(id: &str) -> String {
        format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"tools/list\",\"params\":{{}}}}\n")
    }

    /// #127 per ID: a cancel written behind more frames than the input
    /// channel holds still reaches its request's outcome before that outcome
    /// is decided.
    #[test]
    fn a_cancel_behind_a_full_input_buffer_suppresses_its_outcome() {
        let fixture = Fixture::new();
        let mut burst = list("\"X\"");
        for id in 1..=40 {
            burst.push_str(&list(&id.to_string()));
        }
        burst.push_str("{\"jsonrpc\":\"2.0\",\"method\":\"notifications/cancelled\",\"params\":{\"requestId\":\"X\"}}\n");
        fixture.write(&burst);
        let mut relay = fixture.relay_on(&fixture.frames);
        run_to_quiet(&mut relay);
        let written = String::from_utf8(std::mem::take(&mut relay.stdout)).unwrap();
        assert_eq!(written.lines().count(), 40, "{written}");
        assert!(
            !written.contains("\"X\""),
            "the cancelled outcome was written: {written}"
        );
    }

    #[test]
    fn reconnect_retains_only_attached_selections_and_filters_lost_roots() {
        for code in [None, Some("index_not_ready"), Some("checkout_capacity")] {
            let fixture = Fixture::new();
            let selected = fixture._temp.path().join("selected");
            std::fs::create_dir_all(selected.join(".git")).unwrap();
            let value = json!({"jsonrpc":"2.0","id":8,"method":"tools/call",
                "params":{"name":"trellis_workspace_describe",
                    "arguments":{"schemaVersion":1,"workspace":selected}}});
            let captured = explicit_selection(&value, Default::default()).unwrap();
            let identity = crate::store::topology::WorkspaceIdentity::discover_unattached(
                Some(&selected),
                &selected,
            )
            .unwrap()
            .attach_marker()
            .unwrap();
            let expected = protocol::McpAttachment::from_identity(&identity);
            let mut relay = fixture.relay_on(&fixture.frames);
            let (stream, _peer) = UnixStream::pair().unwrap();
            relay.daemon = Some(DaemonConnection {
                stream,
                generation: 0,
            });
            relay.forwarded.insert(
                1,
                Forwarded {
                    value,
                    line: Vec::new(),
                    key: None,
                    call: true,
                    deadline: Instant::now() + crate::testing::HANG_BACKSTOP,
                    retried: false,
                    selection: Some(captured),
                    due: false,
                    stream: false,
                    generation: 0,
                },
            );
            let mut envelope = json!({"workspace":identity.root});
            if let Some(code) = code {
                envelope["error"] = json!({"code":code});
            }
            let reply = json!({"jsonrpc":"2.0","id":8,
                "result":{"isError":code.is_some(),"structuredContent":envelope}});
            let (tx, rx) = std::sync::mpsc::channel();
            tx.send((0, Ok((1, serde_json::to_vec(&reply).unwrap()))))
                .unwrap();
            relay.collect_replies(&rx).unwrap();
            assert_eq!(
                relay.attachments.len(),
                usize::from(code != Some("checkout_capacity"))
            );
            if code == Some("checkout_capacity") {
                continue;
            }
            assert!(expected.matches(relay.attachments.get(&identity.root).unwrap()));
            // A changed root is skipped, not forgotten, and never attached as
            // its successor. A second valid selection still reconnects.
            let valid = fixture._temp.path().join("valid");
            std::fs::create_dir_all(valid.join(".git")).unwrap();
            let valid = crate::store::topology::WorkspaceIdentity::discover_unattached(
                Some(&valid),
                &valid,
            )
            .unwrap()
            .attach_marker()
            .unwrap();
            relay.attachments.insert(valid.root.clone(), valid);
            std::fs::rename(&selected, selected.with_extension("moved")).unwrap();
            std::fs::create_dir_all(selected.join(".git")).unwrap();
            let recorded = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let seen = recorded.clone();
            let (stream, _peer) = UnixStream::pair().unwrap();
            let mut stream = Some(stream);
            relay.connect = Box::new(move |generation, attachments| {
                *seen.lock().unwrap() = attachments.to_vec();
                Ok(DaemonConnection {
                    stream: stream.take().unwrap(),
                    generation,
                })
            });
            relay.daemon = None;
            assert!(relay.send(9, b"{}", false));
            let restored = recorded.lock().unwrap();
            assert_eq!(restored.len(), 1);
            assert_eq!(
                restored[0].root,
                fixture._temp.path().join("valid").canonicalize().unwrap()
            );
            assert_eq!(
                relay.attachments.len(),
                2,
                "a transient refusal must not forget identity"
            );
        }
    }

    /// A cancel removes everything live under its ID: a duplicate-ID refusal
    /// and the original forwarded request.
    #[test]
    fn a_cancel_removes_the_original_and_its_duplicate() {
        let fixture = Fixture::new();
        fixture.write(&format!(
            "{}{}",
            list("8"),
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/cancelled\",\"params\":{\"requestId\":8}}\n"
        ));
        let mut relay = fixture.relay_on(&fixture.frames);
        let value = json!({"jsonrpc":"2.0","id":8,"method":"tools/list"});
        relay.forwarded.insert(
            1,
            Forwarded {
                value,
                line: Vec::new(),
                key: Some(crate::mcp::wire::IdKey::Integer(8)),
                call: false,
                deadline: Instant::now() + RELAY_REPLY_BOUND,
                retried: true,
                selection: None,
                due: false,
                stream: false,
                generation: 0,
            },
        );
        run_to_quiet(&mut relay);
        assert!(
            relay.forwarded.is_empty(),
            "the original survived its cancel"
        );
        let written = String::from_utf8(std::mem::take(&mut relay.stdout)).unwrap();
        assert!(written.is_empty(), "{written}");
    }

    /// Continuous input cannot hold a due outcome past its fence: the fence
    /// handles only what was written before it.
    #[test]
    fn continuous_input_cannot_hold_a_due_reply() {
        let fixture = Fixture::new();
        let fd = fixture.fds[1];
        // Non-blocking, so the writer can stop even when nothing drains the
        // pipe after the gate returns.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        assert_eq!(
            unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) },
            0
        );
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let writing = stop.clone();
        let writer = thread::spawn(move || {
            let line = "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}\n";
            let mut pending = line;
            while !writing.load(Ordering::Acquire) {
                let n = unsafe { libc::write(fd, pending.as_ptr().cast(), pending.len()) };
                if n < 0 {
                    if io::Error::last_os_error().kind() != io::ErrorKind::WouldBlock {
                        break;
                    }
                    thread::sleep(Duration::from_millis(1));
                    continue;
                }
                // Keep frames whole: finish a partly written line first.
                pending = &pending[n as usize..];
                if pending.is_empty() {
                    pending = line;
                }
            }
            // Complete any partial frame so the reader never sees a torn one.
            while !pending.is_empty() && pending.len() != line.len() {
                let n = unsafe { libc::write(fd, pending.as_ptr().cast(), pending.len()) };
                if n > 0 {
                    pending = &pending[n as usize..];
                } else {
                    break;
                }
            }
        });
        thread::sleep(Duration::from_millis(20));
        let (gate, _) = fixture.gate_until(
            &fixture.frames,
            Instant::now() + crate::testing::HANG_BACKSTOP,
        );
        stop.store(true, Ordering::Release);
        writer.join().unwrap();
        assert!(matches!(gate, ReplyGate::Write), "{gate:?}");
    }

    /// With the due cap full, the relay reads no more input; outcomes the
    /// fence cannot settle by their bound become outcome_unknown, so memory
    /// and decisions stay bounded.
    #[test]
    fn a_full_due_cap_pauses_input_and_ends_in_outcome_unknown() {
        let fixture = Fixture::new();
        let mut burst = String::new();
        for id in 1..=6 {
            burst.push_str(&format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"tools/call\",\"params\":{{\"name\":\"trellis_workspace_describe\",\"arguments\":{{\"schemaVersion\":1}},\"_meta\":{{\"io.modelcontextprotocol/protocolVersion\":\"2026-07-28\",\"io.modelcontextprotocol/clientCapabilities\":{{}}}}}}}}\n"
            ));
        }
        fixture.write(&burst);
        let mut relay = fixture.relay_on(&fixture.frames);
        relay.max_due = 4;
        relay.call_bound = Duration::from_millis(300);
        let deadline = Instant::now() + crate::testing::HANG_BACKSTOP;
        while String::from_utf8_lossy(&relay.stdout).lines().count() < 6 {
            relay.turn().unwrap();
            assert!(relay.due.len() <= 4, "due outcomes grew past the cap");
            assert!(Instant::now() < deadline, "the relay never decided");
        }
        let written = String::from_utf8(std::mem::take(&mut relay.stdout)).unwrap();
        assert!(
            written.contains("outcome_unknown"),
            "a full cap claimed it settled unread input: {written}"
        );
    }

    /// A flood of invalid calls with no daemon is answered invalid_request,
    /// with due outcomes bounded throughout.
    #[test]
    fn an_invalid_call_flood_stays_bounded() {
        let fixture = Fixture::new();
        let mut burst = String::new();
        for id in 1..=300 {
            burst.push_str(&format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"tools/call\",\"params\":{{\"name\":\"trellis_workspace_describe\",\"arguments\":{{}},\"_meta\":{{\"io.modelcontextprotocol/protocolVersion\":\"2026-07-28\",\"io.modelcontextprotocol/clientCapabilities\":{{}}}}}}}}\n"
            ));
        }
        let fd = fixture.fds[1];
        let writer = thread::spawn(move || {
            let mut written = 0;
            while written < burst.len() {
                let n = unsafe {
                    libc::write(fd, burst[written..].as_ptr().cast(), burst.len() - written)
                };
                assert!(n > 0);
                written += n as usize;
            }
        });
        let mut relay = fixture.relay_on(&fixture.frames);
        let deadline = Instant::now() + crate::testing::HANG_BACKSTOP;
        while String::from_utf8_lossy(&relay.stdout).lines().count() < 300 {
            relay.turn().unwrap();
            assert!(relay.due.len() <= MAX_DUE);
            assert!(Instant::now() < deadline, "the flood was not answered");
        }
        writer.join().unwrap();
        for line in String::from_utf8(std::mem::take(&mut relay.stdout))
            .unwrap()
            .lines()
        {
            let reply: serde_json::Value = serde_json::from_str(line).unwrap();
            assert_eq!(
                reply["result"]["structuredContent"]["error"]["code"], "invalid_request",
                "{reply}"
            );
        }
    }

    /// Decision 0009 §7: a call's settling ends by its own deadline. Input
    /// the stdin reader has not delivered by then makes the outcome
    /// outcome_unknown at that bound, not a later decision.
    #[test]
    fn settling_ends_by_the_calls_bound() {
        use std::sync::atomic::Ordering::SeqCst;
        let fixture = Fixture::new();
        // A complete frame the reader is held from delivering.
        fixture.fence.hold_reads.store(true, SeqCst);
        fixture.write("{\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}\n");
        let bound = Instant::now() + Duration::from_millis(200);
        // Released only well after the bound, or once the gate decided, so a
        // gate that settles past its bound would see the frame and write.
        let (decided_tx, decided_rx) = std::sync::mpsc::channel::<()>();
        let fence = fixture.fence.clone();
        let releaser = thread::spawn(move || {
            let _ = decided_rx.recv_timeout(Duration::from_secs(3));
            fence.hold_reads.store(false, SeqCst);
        });
        let (gate, _) = fixture.gate_until(&fixture.frames, bound);
        let _ = decided_tx.send(());
        releaser.join().unwrap();
        assert!(
            matches!(gate, ReplyGate::Unknown),
            "the gate settled past its bound"
        );
    }

    #[test]
    fn a_cancel_written_before_the_decision_wins_even_if_unread() {
        for _ in 0..50 {
            let fixture = Fixture::new();
            fixture.write(CANCEL_A);
            assert!(matches!(fixture.gate(), ReplyGate::Cancelled));
        }
    }

    #[test]
    fn a_cancel_written_just_after_the_decision_cannot_suppress_the_reply() {
        for _ in 0..50 {
            let fixture = Fixture::new();
            // A complete non-cancel frame is pending at the decision point.
            fixture.write("{\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}\n");
            let fd = fixture.fds[1];
            *fixture.fence.after_sample.lock().unwrap() = Some(Box::new(move || {
                assert_eq!(
                    unsafe { libc::write(fd, CANCEL_A.as_ptr().cast(), CANCEL_A.len()) },
                    CANCEL_A.len() as isize
                );
            }));
            assert!(matches!(fixture.gate(), ReplyGate::Write));
        }
    }

    /// Block until the read end reports that no writer remains.
    fn wait_for_hangup(fd: libc::c_int) {
        let deadline = Instant::now() + crate::testing::HANG_BACKSTOP;
        loop {
            let mut ready = libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            if unsafe { libc::poll(&mut ready, 1, 0) } > 0 && ready.revents & libc::POLLHUP != 0 {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "the closed write end never hung up"
            );
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn stdin_eof_before_the_decision_cancels_the_reply() {
        for _ in 0..50 {
            let mut fixture = Fixture::new();
            // The client closes its input before the reply exists.
            unsafe { libc::close(fixture.fds[1]) };
            fixture.fds[1] = -1;
            wait_for_hangup(fixture.fds[0]);
            assert!(matches!(fixture.gate(), ReplyGate::Cancelled));
        }
    }

    #[test]
    fn stdin_eof_behind_buffered_frames_before_the_decision_cancels_the_reply() {
        use std::sync::atomic::Ordering::SeqCst;
        for _ in 0..50 {
            let mut fixture = Fixture::new();
            // Hold the reader so the frame is provably still buffered when the
            // decision is sampled, then close: all before the reply exists.
            fixture.fence.hold_reads.store(true, SeqCst);
            fixture.write("{\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}\n");
            unsafe { libc::close(fixture.fds[1]) };
            fixture.fds[1] = -1;
            wait_for_hangup(fixture.fds[0]);
            assert!(
                fixture.fence.pending().unwrap() > 0,
                "precondition: bytes buffered"
            );
            let fence = fixture.fence.clone();
            *fixture.fence.after_sample.lock().unwrap() = Some(Box::new(move || {
                assert!(
                    fence.pending().unwrap() > 0,
                    "the sample saw buffered bytes"
                );
                fence.hold_reads.store(false, SeqCst);
            }));
            assert!(matches!(fixture.gate(), ReplyGate::Cancelled));
        }
    }

    #[test]
    fn a_write_and_close_between_the_two_measurements_counts_before_the_decision() {
        use std::sync::atomic::Ordering::SeqCst;
        for _ in 0..50 {
            let mut fixture = Fixture::new();
            fixture.fence.hold_reads.store(true, SeqCst);
            // After pending bytes are measured and before hang-up is checked,
            // the client writes a cancel for the active request and closes.
            let (fd, read_fd) = (fixture.fds[1], fixture.fds[0]);
            *fixture.fence.between_measures.lock().unwrap() = Some(Box::new(move || {
                assert_eq!(
                    unsafe { libc::write(fd, CANCEL_A.as_ptr().cast(), CANCEL_A.len()) },
                    CANCEL_A.len() as isize
                );
                unsafe { libc::close(fd) };
                // A process forked by a concurrent test can hold a copy of the
                // write end until it execs; the close is only complete once
                // the read end hangs up.
                wait_for_hangup(read_fd);
            }));
            let fence = fixture.fence.clone();
            *fixture.fence.after_sample.lock().unwrap() = Some(Box::new(move || {
                fence.hold_reads.store(false, SeqCst);
            }));
            let gate = fixture.gate();
            fixture.fds[1] = -1;
            assert!(matches!(gate, ReplyGate::Cancelled));
        }
    }

    #[test]
    fn a_failed_hangup_check_is_an_unknown_outcome() {
        let fixture = Fixture::new();
        fixture.write(CANCEL_A);
        fixture
            .fence
            .fail_poll
            .store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(matches!(fixture.gate(), ReplyGate::Unknown));
    }

    #[test]
    fn stdin_eof_just_after_the_decision_cannot_suppress_the_reply() {
        for _ in 0..50 {
            let mut fixture = Fixture::new();
            // Right after the decision is sampled the client closes its input,
            // and the reader delivers that EOF before the gate drains.
            let fd = fixture.fds[1];
            let fence = fixture.fence.clone();
            *fixture.fence.after_sample.lock().unwrap() = Some(Box::new(move || {
                unsafe { libc::close(fd) };
                let deadline = Instant::now() + crate::testing::HANG_BACKSTOP;
                while !fence.closed.load(std::sync::atomic::Ordering::SeqCst) {
                    assert!(Instant::now() < deadline, "EOF never delivered");
                    thread::sleep(Duration::from_millis(1));
                }
            }));
            let (gate, deferred) = fixture.gate_on(&fixture.frames);
            fixture.fds[1] = -1;
            assert!(matches!(gate, ReplyGate::Write));
            assert!(
                matches!(deferred, Some((crate::mcp::wire::Frame::Eof, _, _))),
                "the post-decision EOF is deferred until after the reply"
            );
        }
    }

    #[test]
    fn unmeasurable_pending_input_is_an_unknown_outcome() {
        let fixture = Fixture::new();
        fixture.write(CANCEL_A);
        fixture.fence.fail_fionread.store(true, Ordering::SeqCst);
        assert!(matches!(fixture.gate(), ReplyGate::Unknown));
    }

    #[test]
    fn a_later_frame_queued_at_the_gate_is_deferred_unhandled() {
        const LATER: &str = "{\"jsonrpc\":\"2.0\",\"id\":\"B\",\"method\":\"tools/list\"}\n";
        for _ in 0..50 {
            let fixture = Fixture::new();
            // A real pre-decision frame is pending in the pipe.
            fixture.write("{\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}\n");
            // Right after the decision offset is sampled, a later frame is
            // written and fully delivered to the channel before the gate drains.
            let fd = fixture.fds[1];
            let fence = fixture.fence.clone();
            let decided = std::sync::Arc::new(std::sync::Mutex::new(None));
            let sampled = decided.clone();
            *fixture.fence.after_sample.lock().unwrap() = Some(Box::new(move || {
                use std::sync::atomic::Ordering::SeqCst;
                *sampled.lock().unwrap() = Some(fence.read_total.load(SeqCst));
                assert_eq!(
                    unsafe { libc::write(fd, LATER.as_ptr().cast(), LATER.len()) },
                    LATER.len() as isize
                );
                let through = fence.written().unwrap();
                let deadline = Instant::now() + crate::testing::HANG_BACKSTOP;
                while !fence.settled(through) {
                    assert!(Instant::now() < deadline, "later frame never delivered");
                    thread::sleep(Duration::from_millis(1));
                }
            }));
            let (gate, deferred) = fixture.gate_on(&fixture.frames);
            assert!(matches!(gate, ReplyGate::Write));
            match deferred {
                Some((crate::mcp::wire::Frame::Line(bytes), end, _)) => {
                    assert_eq!(bytes, LATER.trim_end().as_bytes());
                    let total = decided.lock().unwrap().unwrap();
                    assert!(end > total, "the deferred frame ends after the decision");
                }
                other => panic!("the later frame was not deferred: {other:?}"),
            }
            // Nothing written after the decision was handled by the gate.
            assert!(fixture.frames.try_recv().is_err());
        }
    }

    #[test]
    fn later_input_cannot_stall_the_gate() {
        // Nothing was written before the decision, but a producer keeps the
        // frame channel permanently non-empty with later input. An unbounded
        // drain would never return; the gate must decide at once.
        let (sender, frames) = std::sync::mpsc::channel();
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let (queued, first) = std::sync::mpsc::channel();
        let producer = {
            let stop = stop.clone();
            thread::spawn(move || {
                let mut queued = Some(queued);
                let line = b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}".to_vec();
                while !stop.load(Ordering::Acquire) {
                    // Every frame ends after the empty decision offset.
                    if sender
                        .send((
                            crate::mcp::wire::Frame::Line(line.clone()),
                            u64::MAX,
                            Instant::now(),
                        ))
                        .is_err()
                    {
                        break;
                    }
                    if let Some(queued) = queued.take() {
                        let _ = queued.send(());
                    }
                }
            })
        };
        // At least one later frame is queued before the gate runs.
        first.recv_timeout(crate::testing::HANG_BACKSTOP).unwrap();
        let (done, decided) = std::sync::mpsc::channel();
        let gate = thread::spawn(move || {
            let fixture = Fixture::new();
            let (gate, deferred) = fixture.gate_on(&frames);
            let _ = done.send(matches!(gate, ReplyGate::Write) && deferred.is_some());
        });
        let outcome = decided.recv_timeout(crate::testing::HANG_BACKSTOP);
        stop.store(true, Ordering::Release);
        producer.join().unwrap();
        assert_eq!(outcome, Ok(true), "later input stalled the reply gate");
        gate.join().unwrap();
    }

    // --- Push event streams (#1456) ---

    const META: &str = r#""_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{"extensions":{"io.modelcontextprotocol/events":{}}}}"#;

    fn stream(id: u64) -> String {
        format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"events/stream\",\"params\":{{\"name\":\"evidence.fresh\",{META}}}}}\n"
        )
    }

    /// A relay over `frames` whose daemon is the far end of a socket pair, and that end.
    fn relay_with_daemon<'a>(
        fixture: &'a Fixture,
        frames: &'a FrameReceiver,
    ) -> (Relay<'a, Vec<u8>>, UnixStream) {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let mut relay = fixture.relay_on(frames);
        relay.daemon = Some(DaemonConnection {
            stream: ours,
            generation: 0,
        });
        (relay, theirs)
    }

    fn written(relay: &mut Relay<'_, Vec<u8>>) -> Vec<Value> {
        String::from_utf8(std::mem::take(&mut relay.stdout))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn notification(method: &str, id: u64) -> Vec<u8> {
        serde_json::to_vec(&json!({"jsonrpc":"2.0","method":method,
            "params":{"cursor":null,"_meta":{"io.modelcontextprotocol/subscriptionId":id}}}))
        .unwrap()
    }

    /// A stream is forwarded with no reply bound; the daemon's notifications for it are
    /// written while it is open, and none after the client cancels it.
    #[test]
    fn a_stream_relays_notifications_until_it_is_cancelled() {
        use std::io::BufRead;
        let fixture = Fixture::new();
        fixture.write(&stream(5));
        let (mut relay, daemon) = relay_with_daemon(&fixture, &fixture.frames);
        run_to_quiet(&mut relay);
        let mut forwarded = String::new();
        std::io::BufReader::new(&daemon)
            .read_line(&mut forwarded)
            .unwrap();
        let (relay_id, line) = forwarded.trim_end().split_once(' ').unwrap();
        let relay_id: u64 = relay_id.parse().unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(line).unwrap()["method"],
            "events/stream"
        );
        assert!(relay.forwarded[&relay_id].stream);
        assert_eq!(relay.next_deadline(), None, "a stream has no reply bound");
        let (replies_tx, replies) = std::sync::mpsc::channel::<DaemonReply>();
        for method in ["notifications/events/active", "notifications/events/event"] {
            replies_tx
                .send((0, Ok((relay_id, notification(method, 5)))))
                .unwrap();
        }
        relay.collect_replies(&replies).unwrap();
        run_to_quiet(&mut relay);
        let lines = written(&mut relay);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert_eq!(lines[1]["method"], "notifications/events/event");
        assert!(
            relay.forwarded.contains_key(&relay_id),
            "the stream stays open"
        );

        fixture.write(
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/cancelled\",\"params\":{\"requestId\":5}}\n",
        );
        run_to_quiet(&mut relay);
        replies_tx
            .send((
                0,
                Ok((relay_id, notification("notifications/events/event", 5))),
            ))
            .unwrap();
        relay.collect_replies(&replies).unwrap();
        run_to_quiet(&mut relay);
        assert!(
            written(&mut relay).is_empty(),
            "an event after the cancel was written"
        );
        assert!(relay.forwarded.is_empty());
    }

    /// Open streams count against their own limit of eight, never the request limits.
    #[test]
    fn streams_have_their_own_limit() {
        let fixture = Fixture::new();
        let mut input: String = (1..=9).map(stream).collect();
        input.push_str(&format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":10,\"method\":\"tools/list\",\"params\":{{{META}}}}}\n"
        ));
        fixture.write(&input);
        let (mut relay, _daemon) = relay_with_daemon(&fixture, &fixture.frames);
        run_to_quiet(&mut relay);
        let refused = written(&mut relay);
        assert_eq!(refused.len(), 1, "{refused:?}");
        assert_eq!(refused[0]["id"], 9);
        assert_eq!(refused[0]["error"]["code"], -32025);
        assert_eq!(
            refused[0]["error"]["data"],
            json!({"limit":"subscriptions","max":8})
        );
        assert_eq!(relay.forwarded.values().filter(|f| f.stream).count(), 8);
        assert_eq!(relay.forwarded.values().filter(|f| !f.stream).count(), 1);
    }

    /// A daemon connection that a later request's write finds broken, before its reader has
    /// reported anything, takes the same recovery as a reader error: the open stream is told
    /// events may have been missed and is reopened on the new connection, never stranded.
    #[test]
    fn a_write_detected_loss_recovers_open_streams() {
        use std::io::BufRead;
        let fixture = Fixture::new();
        fixture.write(&stream(5));
        let (mut relay, daemon) = relay_with_daemon(&fixture, &fixture.frames);
        run_to_quiet(&mut relay);
        assert_eq!(relay.forwarded.values().next().unwrap().generation, 0);
        // The first daemon goes away; its reader has not reported it.
        drop(daemon);
        let (ours, theirs) = UnixStream::pair().unwrap();
        let mut next = Some(ours);
        relay.connect = Box::new(move |generation, _| {
            Ok(DaemonConnection {
                stream: next
                    .take()
                    .ok_or_else(|| io::Error::other("one replacement"))?,
                generation,
            })
        });
        fixture.write(&format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":6,\"method\":\"tools/list\",\"params\":{{{META}}}}}\n"
        ));
        run_to_quiet(&mut relay);
        let lines = written(&mut relay);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(lines[0]["method"], "notifications/events/error");
        assert_eq!(lines[0]["params"]["error"]["message"], "daemon_unavailable");
        assert_eq!(
            lines[0]["params"]["_meta"]["io.modelcontextprotocol/subscriptionId"],
            5
        );
        // Both reached the replacement: the new request, then the reopened stream.
        let mut reader = std::io::BufReader::new(&theirs);
        let mut methods = Vec::new();
        for _ in 0..2 {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let (_, frame) = line.trim_end().split_once(' ').unwrap();
            methods.push(serde_json::from_str::<Value>(frame).unwrap()["method"].clone());
        }
        assert_eq!(methods, [json!("tools/list"), json!("events/stream")]);
        let stream = relay.forwarded.values().find(|f| f.stream).unwrap();
        assert_eq!((stream.generation, stream.retried), (1, true));
        assert!(relay.lost_generations.is_empty());
    }

    /// A client too slow to take a stream's notifications holds at most its backlog of them;
    /// later ones are dropped, and the stream is told so once, after the backlog.
    #[test]
    fn a_slow_client_drops_events_beyond_the_backlog_and_is_told() {
        let fixture = Fixture::new();
        fixture.write(&stream(5));
        let (mut relay, _daemon) = relay_with_daemon(&fixture, &fixture.frames);
        run_to_quiet(&mut relay);
        let relay_id = *relay.forwarded.keys().next().unwrap();
        let (replies_tx, replies) = std::sync::mpsc::channel::<DaemonReply>();
        for _ in 0..40 {
            replies_tx
                .send((
                    0,
                    Ok((relay_id, notification("notifications/events/event", 5))),
                ))
                .unwrap();
        }
        relay.collect_replies(&replies).unwrap();
        assert_eq!(relay.due.len(), STREAM_BACKLOG + 1);
        run_to_quiet(&mut relay);
        let lines = written(&mut relay);
        assert_eq!(lines.len(), STREAM_BACKLOG + 1, "{lines:?}");
        assert!(
            lines[..STREAM_BACKLOG]
                .iter()
                .all(|line| line["method"] == "notifications/events/event")
        );
        assert_eq!(
            lines[STREAM_BACKLOG]["method"],
            "notifications/events/error"
        );
        assert_eq!(
            lines[STREAM_BACKLOG]["params"]["error"]["message"],
            "events_dropped"
        );
        // Once taken, the stream flows again.
        replies_tx
            .send((
                0,
                Ok((relay_id, notification("notifications/events/event", 5))),
            ))
            .unwrap();
        relay.collect_replies(&replies).unwrap();
        run_to_quiet(&mut relay);
        assert_eq!(written(&mut relay).len(), 1);
    }

    /// A notification backlog never fills the outcome cap: a cancel queued behind it is
    /// still read at the next fence, and nothing more is written for the stream.
    #[test]
    fn a_queued_cancel_is_read_past_a_notification_backlog() {
        let fixture = Fixture::new();
        fixture.write(&stream(5));
        let (mut relay, _daemon) = relay_with_daemon(&fixture, &fixture.frames);
        relay.max_due = 4;
        run_to_quiet(&mut relay);
        let relay_id = *relay.forwarded.keys().next().unwrap();
        let (replies_tx, replies) = std::sync::mpsc::channel::<DaemonReply>();
        for _ in 0..STREAM_BACKLOG {
            replies_tx
                .send((
                    0,
                    Ok((relay_id, notification("notifications/events/event", 5))),
                ))
                .unwrap();
        }
        relay.collect_replies(&replies).unwrap();
        assert!(relay.due.len() > relay.max_due);
        fixture.write(
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/cancelled\",\"params\":{\"requestId\":5}}\n",
        );
        run_to_quiet(&mut relay);
        assert!(written(&mut relay).is_empty(), "events after the cancel");
        assert!(relay.forwarded.is_empty());
    }

    /// Many streams that overflow one after another, ended by a cancel, by the daemon's error
    /// reply or by a lost daemon, leave no overflow marker behind.
    #[test]
    fn overflow_markers_never_outlive_their_streams() {
        let fixture = Fixture::new();
        let (mut relay, daemon) = relay_with_daemon(&fixture, &fixture.frames);
        // The daemon end reads everything forwarded, so the socket never fills.
        let drain = std::thread::spawn(move || {
            let mut daemon = daemon;
            let _ = io::copy(&mut daemon, &mut io::sink());
        });
        let (replies_tx, replies) = std::sync::mpsc::channel::<DaemonReply>();
        for id in 1..=30u64 {
            fixture.write(&stream(id));
            run_to_quiet(&mut relay);
            let relay_id = *relay
                .forwarded
                .iter()
                .find(|(_, f)| f.value["id"] == id)
                .unwrap()
                .0;
            for _ in 0..=STREAM_BACKLOG {
                replies_tx
                    .send((
                        0,
                        Ok((relay_id, notification("notifications/events/event", id))),
                    ))
                    .unwrap();
            }
            relay.collect_replies(&replies).unwrap();
            assert!(relay.overflowed.contains(&relay_id));
            if id % 2 == 0 {
                fixture.write(&format!(
                    "{{\"jsonrpc\":\"2.0\",\"method\":\"notifications/cancelled\",\"params\":{{\"requestId\":{id}}}}}\n"
                ));
            } else {
                let error = format!(
                    "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"error\":{{\"code\":-32603,\"message\":\"Internal error\"}}}}"
                );
                replies_tx
                    .send((0, Ok((relay_id, error.into_bytes()))))
                    .unwrap();
                relay.collect_replies(&replies).unwrap();
            }
            run_to_quiet(&mut relay);
            written(&mut relay);
            assert!(relay.forwarded.is_empty(), "stream {id} still forwarded");
            assert!(relay.overflowed.is_empty(), "stream {id} left its marker");
        }
        // A lost daemon ends the last one.
        fixture.write(&stream(99));
        run_to_quiet(&mut relay);
        let relay_id = *relay.forwarded.keys().next().unwrap();
        for _ in 0..=STREAM_BACKLOG {
            replies_tx
                .send((
                    0,
                    Ok((relay_id, notification("notifications/events/event", 99))),
                ))
                .unwrap();
        }
        replies_tx
            .send((0, Err(io::Error::from(io::ErrorKind::UnexpectedEof))))
            .unwrap();
        relay.collect_replies(&replies).unwrap();
        run_to_quiet(&mut relay);
        assert!(relay.forwarded.is_empty());
        assert!(relay.overflowed.is_empty());
        drain.join().unwrap();
    }

    /// When the daemon connection is lost, each open stream is told events may have been
    /// missed, and one that cannot be reopened ends with the failed forward's error.
    #[test]
    fn a_lost_daemon_reports_a_gap_on_each_stream() {
        let fixture = Fixture::new();
        fixture.write(&stream(5));
        let (mut relay, daemon) = relay_with_daemon(&fixture, &fixture.frames);
        run_to_quiet(&mut relay);
        let (replies_tx, replies) = std::sync::mpsc::channel::<DaemonReply>();
        drop(daemon);
        replies_tx
            .send((0, Err(io::Error::from(io::ErrorKind::UnexpectedEof))))
            .unwrap();
        relay.collect_replies(&replies).unwrap();
        run_to_quiet(&mut relay);
        let lines = written(&mut relay);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert_eq!(lines[0]["method"], "notifications/events/error");
        assert_eq!(lines[0]["params"]["error"]["message"], "daemon_unavailable");
        assert_eq!(
            lines[0]["params"]["_meta"]["io.modelcontextprotocol/subscriptionId"],
            5
        );
        assert_eq!(lines[1]["id"], 5);
        assert_eq!(lines[1]["error"]["data"]["code"], "daemon_unavailable");
        assert!(relay.forwarded.is_empty());
    }
}

#[cfg(test)]
mod relay_failure_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn unresolved_tool_input_keeps_closed_application_and_selection_precedence() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("checkout");
        std::fs::create_dir_all(root.join(".git")).unwrap();
        let workspace =
            crate::store::topology::WorkspaceIdentity::discover_unattached(Some(&root), &root)
                .unwrap();
        for (selection, code, reason) in [
            (json!(42), "invalid_request", None),
            (json!("x".repeat(4097)), "invalid_request", None),
            (
                json!("../relative"),
                "workspace_selection_failed",
                Some("not_absolute"),
            ),
        ] {
            let request = json!({"jsonrpc":"2.0","id":"validation",
                "method":"tools/call","params":{"name":"trellis_workspace_describe",
                "arguments":{"schemaVersion":1,"workspace":selection},
                "_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28",
                    "io.modelcontextprotocol/clientCapabilities":{}}}});
            let reply = mcp_failure(
                &request,
                "daemon_unavailable",
                &workspace,
                Default::default(),
            );
            assert_eq!(reply["id"], "validation", "{reply}");
            assert_eq!(reply["result"]["isError"], true, "{reply}");
            let envelope = &reply["result"]["structuredContent"];
            assert_eq!(envelope["error"]["code"], code, "{reply}");
            assert_eq!(envelope["error"]["reason"].as_str(), reason, "{reply}");
            assert_eq!(envelope["requestId"], "validation");
            assert!(envelope["error"]["attemptedWorkspace"].is_object());
            assert!(envelope.get("workspace").is_none());
            assert!(envelope.get("catchingUp").is_none());
            let summary = reply["result"]["content"][0]["text"].as_str().unwrap();
            assert_eq!(
                summary,
                format!(
                    "trellis_workspace_describe failed: {code}: {}",
                    envelope["error"]["message"].as_str().unwrap()
                )
            );
            assert!(summary.len() <= 512);
        }
        let legacy = json!({"jsonrpc":"2.0","id":2,"method":"tools/call",
            "params":{"name":"trellis_workspace_describe","arguments":{"schemaVersion":1}}});
        let reply = mcp_failure(
            &legacy,
            "daemon_unavailable",
            &workspace,
            Default::default(),
        );
        assert_eq!(reply["result"]["structuredContent"]["requestId"], 2);
        assert_eq!(
            reply["result"]["structuredContent"]["error"]["reason"],
            "unavailable"
        );
        assert!(reply["result"].get("resultType").is_none(), "{reply}");
    }
    /// #1869: the relay checks `trellis_show` by its connection's contract, so a daemon
    /// failure is never answered as a malformed call.
    #[test]
    fn relay_checks_show_arguments_by_the_tool_set() {
        use crate::mcp::catalog::ToolSet;
        let temp = tempfile::tempdir().unwrap();
        let root = &temp.path().join("checkout");
        std::fs::create_dir_all(root.join(".git")).unwrap();
        let workspace =
            &crate::store::topology::WorkspaceIdentity::discover_unattached(Some(root), root)
                .unwrap();
        let call = |arguments: serde_json::Value| {
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":"trellis_show","arguments":arguments}})
        };
        let target = call(json!({"schemaVersion":1,"target":"a.js","line":1,"workspace":root}));
        let classic = call(
            json!({"schemaVersion":1,"view":"source","path":"a.js","line":1,
            "workspace":root}),
        );
        for (set, valid, invalid) in [
            (ToolSet::Preview, &target, &classic),
            (ToolSet::Default, &classic, &target),
            (ToolSet::All, &classic, &target),
        ] {
            assert!(explicit_selection(valid, set).is_some(), "{set:?}");
            assert!(explicit_selection(invalid, set).is_none(), "{set:?}");
            for (request, code) in [
                (valid, "workspace_selection_failed"),
                (invalid, "invalid_request"),
            ] {
                let reply = mcp_failure(request, "daemon_unavailable", workspace, set);
                let error = &reply["result"]["structuredContent"]["error"];
                assert_eq!(error["code"], code, "{set:?}: {reply}");
            }
            let reply =
                relay_admission_failure(valid, admission::Failure::Deadline, workspace, set);
            let error = &reply["result"]["structuredContent"]["error"];
            assert_eq!(
                error["code"],
                admission::Failure::Deadline.code(),
                "{reply}"
            );
        }
    }
    /// #1861: while disconnected, the relay admits a skill request exactly when the daemon
    /// would, so a tool set without skills gets the daemon's `-32602`.
    #[test]
    fn a_disconnected_relay_refuses_skills_its_tool_set_lacks() {
        use crate::mcp::{catalog::ToolSet, session, wire};
        for (tool_set, skills) in [
            (ToolSet::Default, true),
            (ToolSet::All, true),
            (ToolSet::Explore, false),
            (ToolSet::Preview, false),
        ] {
            for method in ["skills/get", "resources/read"] {
                for mode in [session::Mode::Unselected, session::Mode::Modern] {
                    let request = wire::Request {
                        id: Some(json!("skill")),
                        key: Some(wire::IdKey::String("skill".into())),
                        method: method.into(),
                        params: Some(json!({"uri":"skill://explore-checkout/SKILL.md",
                            "_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28",
                                "io.modelcontextprotocol/clientCapabilities":{}}})),
                    };
                    let (event, _) = protocol_event(request, mode, tool_set);
                    match event {
                        session::Event::Admitted(_) => assert!(skills, "{tool_set:?} {method}"),
                        session::Event::Error(error) => {
                            assert!(!skills, "{tool_set:?} {method}");
                            assert_eq!(error.response()["error"]["code"], -32602);
                        }
                        session::Event::Ignore => panic!("{tool_set:?} {method} was ignored"),
                    }
                }
            }
        }
    }
    #[test]
    fn prompt_relay_admission_failures_are_protocol_errors() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("checkout");
        std::fs::create_dir(&root).unwrap();
        let workspace =
            crate::store::topology::WorkspaceIdentity::discover(Some(&root), &root).unwrap();
        for modern in [false, true] {
            let mut value = json!({"jsonrpc":"2.0","id":129,"method":"prompts/get",
                "params":{"name":"trellis_propose_rules","arguments":{}}});
            if modern {
                value["params"]["_meta"] = json!({
                "io.modelcontextprotocol/protocolVersion":"2026-07-28",
                "io.modelcontextprotocol/clientCapabilities":{}});
            }
            for reason in [
                admission::Failure::Deadline,
                admission::Failure::RelayOutstandingLimit,
            ] {
                let reply = relay_admission_failure(&value, reason, &workspace, Default::default());
                assert_eq!(reply["error"]["code"], -32603);
                assert_eq!(reply["error"]["data"]["code"], reason.code());
                assert!(reply.get("result").is_none());
            }
        }
    }
}

#[cfg(test)]
mod connect_until_tests {
    use super::*;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

    /// One raw non-blocking connect, independent of `connect_until`: `None` once it does not
    /// land at once.
    fn queue_one(path: &Path) -> Option<OwnedFd> {
        let bytes = path.as_os_str().as_encoded_bytes();
        let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
        address.sun_family = libc::AF_UNIX as libc::sa_family_t;
        for (slot, byte) in address.sun_path.iter_mut().zip(bytes) {
            *slot = *byte as libc::c_char;
        }
        let length = std::mem::offset_of!(libc::sockaddr_un, sun_path) + bytes.len() + 1;
        let socket =
            unsafe { OwnedFd::from_raw_fd(libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0)) };
        let fd = socket.as_raw_fd();
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        assert!(unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } >= 0);
        let connected = unsafe {
            libc::connect(
                fd,
                (&raw const address).cast::<libc::sockaddr>(),
                length as libc::socklen_t,
            )
        };
        (connected == 0).then_some(socket)
    }

    /// A listener that never accepts, its accept queue shrunk to one and then filled.
    fn full_listener(path: &Path) -> (std::os::unix::net::UnixListener, Vec<OwnedFd>) {
        let listener = std::os::unix::net::UnixListener::bind(path).unwrap();
        assert_eq!(unsafe { libc::listen(listener.as_raw_fd(), 1) }, 0);
        let queued: Vec<OwnedFd> = std::iter::from_fn(|| queue_one(path)).take(64).collect();
        assert!(queued.len() < 64, "the accept queue never filled");
        (listener, queued)
    }

    fn socket_dir() -> tempfile::TempDir {
        tempfile::Builder::new()
            .prefix("connect-")
            .tempdir_in("/tmp")
            .unwrap()
    }

    /// #1463: a listener whose accept queue is full fails the one connect at once, as
    /// `WouldBlock` (Linux `EAGAIN`) or refused (macOS), however far off the deadline is:
    /// there is no second attempt.
    #[test]
    fn a_full_accept_queue_fails_the_one_connect_at_once() {
        let temp = socket_dir();
        let path = temp.path().join("d.sock");
        let (_listener, _queued) = full_listener(&path);
        let error =
            connect_until(&path, Instant::now() + crate::testing::HANG_BACKSTOP).unwrap_err();
        assert!(
            matches!(
                error.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::ConnectionRefused
            ),
            "{error:?}"
        );
    }

    /// #1463: past its deadline nothing is attempted, even with a listener ready to accept.
    #[test]
    fn nothing_is_attempted_past_the_deadline() {
        let temp = socket_dir();
        let path = temp.path().join("d.sock");
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        listener.set_nonblocking(true).unwrap();
        let error = connect_until(&path, Instant::now()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut, "{error:?}");
        assert!(listener.accept().is_err(), "a connection was made");
    }

    /// No listener is refused at once; a listening one connects, and the stream blocks again.
    #[test]
    fn a_missing_socket_fails_at_once_and_a_listener_connects() {
        let temp = socket_dir();
        let path = temp.path().join("d.sock");
        let deadline = Instant::now() + crate::testing::HANG_BACKSTOP;
        let missing = connect_until(&path, deadline).unwrap_err();
        assert_eq!(missing.kind(), io::ErrorKind::NotFound, "{missing:?}");
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let stream = connect_until(&path, deadline).unwrap();
        let flags = unsafe { libc::fcntl(stream.as_raw_fd(), libc::F_GETFL) };
        assert_eq!(flags & libc::O_NONBLOCK, 0, "the stream is blocking again");
        drop(listener);
    }
}
