//! Bounded, length-delimited socket messages. IDs identify responses after reconnects.
pub mod shared_evidence;

use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Instant;

pub const MAX_FRAME: usize = 1024 * 1024;

pub const MCP_RESTART_REQUIRED: &str = "mcp_restart_required";
pub const MCP_RESTART_MESSAGE: &str =
    "Trellis MCP protocol changed; restart the MCP server to use the installed binary.";

/// Private MCP compatibility, independent of build diagnostics and index identity.
/// Bump the domain revision for incompatible relay changes outside what `identity_of`
/// covers, such as an incompatible `initialize` or `server/discover` result.
pub fn mcp_identity() -> &'static str {
    static IDENTITY: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    IDENTITY.get_or_init(|| identity_of(crate::mcp::catalog::advertised, listed))
}

/// What a session of `tools` lists and is served besides its tools, as fixed in this binary:
/// its events, skills, prompts and the prompt's fixed text. The skill list carries the digest
/// of every skill file. `initialize` and `server/discover` are left out: they carry the
/// version number, which must not require a restart by itself (#1875).
pub(crate) fn listed(tools: crate::mcp::catalog::ToolSet) -> serde_json::Value {
    use crate::mcp::{architecture, events, skills};
    serde_json::json!({
        "events": events::list_for(tools),
        "skills": skills::answer(skills::list_for(tools)),
        "prompts": architecture::list(true),
        "promptText": architecture::prompt_text(tools),
    })
}

/// The MCP identity of the tools that `advertised` lists and of the rest that `listed` gives.
/// It covers every tool set: no set holds every tool, and a session of any set must restart
/// when what it was served changes (#1861).
pub(crate) fn identity_of(
    advertised: impl Fn(
        crate::mcp::catalog::OutputSchemas,
        crate::mcp::catalog::ToolSet,
    ) -> Vec<serde_json::Value>,
    listed: impl Fn(crate::mcp::catalog::ToolSet) -> serde_json::Value,
) -> String {
    use clap::ValueEnum as _;
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    // v4: the attach also carries the connection's tool set (#1597).
    hash.update(b"trellis-mcp-relay-v4\0");
    for &tools in crate::mcp::catalog::ToolSet::value_variants() {
        for schemas in [
            crate::mcp::catalog::OutputSchemas::Full,
            crate::mcp::catalog::OutputSchemas::Envelope,
        ] {
            hash.update(
                serde_json::to_vec(&advertised(schemas, tools)).expect("static MCP catalog"),
            );
        }
        hash.update(serde_json::to_vec(&listed(tools)).expect("static MCP lists"));
    }
    hex::encode(hash.finalize())
}

pub fn check_mcp_identity(value: Option<&serde_json::Value>) -> io::Result<()> {
    if value.and_then(serde_json::Value::as_str) == Some(mcp_identity()) {
        Ok(())
    } else {
        Err(io::Error::other(McpRestartRequired))
    }
}

/// An explicit daemon stop in progress (#1293): the stopping daemon answers
/// every new request with this, before admitting it, so a client may resend
/// even a mutation. Retryable: clients wait for the stop, then re-run the
/// election and reach the successor.
pub const DAEMON_STOPPING: &str = "daemon_stopping";
pub const DAEMON_STOPPING_MESSAGE: &str =
    "daemon_stopping: the daemon is stopping; retry once it has exited";

/// Whether a daemon reply is the stopping daemon's `daemon_stopping` answer.
pub fn is_stopping(payload: &serde_json::Value) -> bool {
    payload
        .get("error")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|error| error.starts_with(DAEMON_STOPPING))
}

/// The `daemon_stopping` answer as an I/O error cause.
#[derive(Debug)]
pub struct DaemonStopping;
impl std::fmt::Display for DaemonStopping {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(DAEMON_STOPPING_MESSAGE)
    }
}
impl std::error::Error for DaemonStopping {}

/// Whether an I/O error carries the `daemon_stopping` answer.
pub fn stopping_error(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|cause| cause.is::<DaemonStopping>())
}

#[derive(Debug)]
pub struct McpRestartRequired;
impl std::fmt::Display for McpRestartRequired {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{MCP_RESTART_REQUIRED}: {MCP_RESTART_MESSAGE}")
    }
}
impl std::error::Error for McpRestartRequired {}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Request {
    pub id: u64,
    pub operation: String,
    pub payload: serde_json::Value,
}

/// A previously verified explicit MCP attachment, carried across daemon generations.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpAttachment {
    pub root: std::path::PathBuf,
    pub root_key: String,
    pub record_id: String,
    pub device: u64,
    pub inode: u64,
}

impl McpAttachment {
    pub fn from_identity(identity: &crate::store::topology::WorkspaceIdentity) -> Self {
        Self {
            root: identity.root.clone(),
            root_key: identity.root_key.clone(),
            record_id: identity.record_id.clone(),
            device: identity.device,
            inode: identity.inode,
        }
    }

    pub fn matches(&self, identity: &crate::store::topology::WorkspaceIdentity) -> bool {
        self.root == identity.root
            && self.root_key == identity.root_key
            && self.record_id == identity.record_id
            && (self.device, self.inode) == (identity.device, identity.inode)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Reply {
    pub id: u64,
    pub payload: serde_json::Value,
}

pub fn write_frame<T: Serialize>(writer: &mut impl Write, message: &T) -> io::Result<()> {
    let bytes = serde_json::to_vec(message).map_err(io::Error::other)?;
    if bytes.len() > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "daemon frame too large",
        ));
    }
    writer.write_all(&(bytes.len() as u32).to_be_bytes())?;
    writer.write_all(&bytes)?;
    writer.flush()
}

pub fn read_frame<T: for<'a> Deserialize<'a>>(reader: &mut impl Read) -> io::Result<T> {
    let mut length = [0; 4];
    reader.read_exact(&mut length)?;
    let size = u32::from_be_bytes(length) as usize;
    if size > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "daemon frame too large",
        ));
    }
    let mut bytes = vec![0; size];
    reader.read_exact(&mut bytes)?;
    serde_json::from_slice(&bytes)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

/// Metrics uses a single absolute budget for the entire frame, including a
/// peer that makes progress one byte at a time.
fn remaining(deadline: Instant) -> io::Result<std::time::Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|duration| !duration.is_zero())
        .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "metrics frame deadline exceeded"))
}

struct DeadlineReader<'a> {
    stream: &'a mut UnixStream,
    deadline: Instant,
}
impl Read for DeadlineReader<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        loop {
            // On macOS SO_RCVTIMEO can reject an already-closed peer even
            // while its final complete frames remain buffered. A nonblocking
            // read still receives those bytes without exceeding this budget.
            let budget = remaining(self.deadline)?.min(std::time::Duration::from_millis(500));
            if let Err(error) = self.stream.set_read_timeout(Some(budget)) {
                if error.raw_os_error() != Some(libc::EINVAL) {
                    return Err(error);
                }
                self.stream.set_nonblocking(true)?;
                let result = self.stream.read(bytes);
                self.stream.set_nonblocking(false)?;
                let count = result?;
                remaining(self.deadline)?;
                return Ok(count);
            }
            match self.stream.read(bytes) {
                Ok(count) => {
                    remaining(self.deadline)?;
                    return Ok(count);
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                    ) =>
                {
                    remaining(self.deadline)?;
                }
                Err(error) => return Err(error),
            }
        }
    }
}

struct DeadlineWriter<'a> {
    stream: &'a mut UnixStream,
    deadline: Instant,
}
impl Write for DeadlineWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        loop {
            self.stream.set_write_timeout(Some(
                remaining(self.deadline)?.min(std::time::Duration::from_millis(500)),
            ))?;
            match self.stream.write(bytes) {
                Ok(count) => {
                    remaining(self.deadline)?;
                    return Ok(count);
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                    ) =>
                {
                    remaining(self.deadline)?;
                }
                Err(error) => return Err(error),
            }
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        // A `UnixStream` flush sends nothing, so it sets no send timeout. By
        // now the peer may have read the frame, replied and closed, and macOS
        // then refuses every socket option with EINVAL.
        remaining(self.deadline)?;
        self.stream.flush()?;
        remaining(self.deadline)?;
        Ok(())
    }
}

pub fn read_frame_until<T: for<'a> Deserialize<'a>>(
    stream: &mut UnixStream,
    deadline: Instant,
) -> io::Result<T> {
    let result = read_frame(&mut DeadlineReader { stream, deadline })?;
    remaining(deadline)?;
    Ok(result)
}

pub fn write_frame_until<T: Serialize>(
    stream: &mut UnixStream,
    message: &T,
    deadline: Instant,
) -> io::Result<()> {
    struct CheckedBytes {
        bytes: Vec<u8>,
        deadline: Instant,
    }
    impl Write for CheckedBytes {
        fn write(&mut self, part: &[u8]) -> io::Result<usize> {
            remaining(self.deadline)?;
            if part.len() > MAX_FRAME.saturating_sub(self.bytes.len()) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "daemon frame too large",
                ));
            }
            self.bytes.extend_from_slice(part);
            remaining(self.deadline)?;
            Ok(part.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            remaining(self.deadline).map(|_| ())
        }
    }
    let mut serialized = CheckedBytes {
        bytes: Vec::new(),
        deadline,
    };
    serde_json::to_writer(&mut serialized, message).map_err(io::Error::other)?;
    remaining(deadline)?;
    let mut writer = DeadlineWriter { stream, deadline };
    writer.write_all(&(serialized.bytes.len() as u32).to_be_bytes())?;
    writer.write_all(&serialized.bytes)?;
    writer.flush()?;
    remaining(deadline)?;
    Ok(())
}

pub fn write_preface_until(stream: &mut UnixStream, deadline: Instant) -> io::Result<()> {
    DeadlineWriter { stream, deadline }.write_all(&[0xff])?;
    remaining(deadline)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #1861: a change to one tool's entry, in either schema form and in one tool set only,
    /// changes the identity.
    #[test]
    fn mcp_identity_covers_the_entries_of_every_tool_set() {
        use crate::mcp::catalog::{OutputSchemas, ToolSet, advertised};
        assert_eq!(identity_of(advertised, listed), mcp_identity());
        for (tool, set) in [
            ("trellis_explore", ToolSet::Explore),
            ("trellis_search", ToolSet::Preview),
            ("trellis_read_source", ToolSet::All),
            ("trellis_declaration", ToolSet::Default),
        ] {
            assert!(set.allows(tool), "{tool}");
            for form in [OutputSchemas::Full, OutputSchemas::Envelope] {
                let advertised = |schemas, tools| {
                    let mut entries = advertised(schemas, tools);
                    for entry in &mut entries {
                        if schemas == form && tools as u8 == set as u8 && entry["name"] == tool {
                            entry["description"] = serde_json::json!("changed");
                        }
                    }
                    entries
                };
                assert_ne!(
                    identity_of(advertised, listed),
                    mcp_identity(),
                    "{tool} {form:?}"
                );
            }
        }
    }

    /// #1875: so does a change to one skill file, prompt or event text of any one tool set.
    /// A changed skill file shows as its digest in the skill list.
    #[test]
    fn mcp_identity_covers_the_skills_prompts_and_events_of_every_tool_set() {
        use crate::mcp::catalog::{ToolSet, advertised};
        use clap::ValueEnum as _;
        // Each set gives its own texts, and the prompt's include the per-app text.
        let (default, explore) = (listed(ToolSet::Default), listed(ToolSet::Explore));
        for field in ["events", "promptText"] {
            assert_ne!(default[field], explore[field], "{field}");
        }
        for listed in [&default, &explore] {
            let text = listed["promptText"]["messages"][0]["content"]["text"]
                .as_str()
                .unwrap();
            assert!(text.contains(crate::mcp::skills::RULES_PER_APP.trim_end()));
        }
        for &set in ToolSet::value_variants() {
            let mut texts = vec![
                "/events/events/0/description",
                "/prompts/prompts/0/description",
                "/promptText/messages/0/content/text",
            ];
            if set.explore_text() {
                assert_eq!(listed(set)["skills"]["skills"], serde_json::json!([]));
            } else {
                texts.push("/skills/skills/3/resources/1/digest");
            }
            for text in texts {
                let listed = |tools: ToolSet| {
                    let mut value = listed(tools);
                    let place = value.pointer_mut(text);
                    if tools as u8 == set as u8 {
                        let place = place.unwrap_or_else(|| panic!("{set:?} {text}"));
                        assert!(place.is_string(), "{set:?} {text}");
                        *place = serde_json::json!("changed");
                    }
                    value
                };
                assert_ne!(
                    identity_of(advertised, listed),
                    mcp_identity(),
                    "{set:?} {text}"
                );
            }
        }
    }

    /// A peer may read a whole frame, reply and close before the writer's
    /// flush. On macOS every socket option is then refused with EINVAL, but
    /// the frame was delivered, so the flush must not fail it.
    #[test]
    fn flush_after_the_peer_read_the_frame_and_closed_succeeds() {
        let (mut stream, mut peer) = UnixStream::pair().unwrap();
        let mut writer = DeadlineWriter {
            stream: &mut stream,
            deadline: Instant::now() + crate::testing::HANG_BACKSTOP,
        };
        writer.write_all(b"frame").unwrap();
        let mut delivered = [0; 5];
        peer.read_exact(&mut delivered).unwrap();
        assert_eq!(&delivered, b"frame");
        drop(peer);
        writer.flush().unwrap();
    }
}
