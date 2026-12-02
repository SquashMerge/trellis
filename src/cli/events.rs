//! `trellis events pending` (#1463): run by a client's prompt hook, it prints the Trellis
//! events not yet delivered to that client session, so they reach the agent's next prompt.
//! It never starts the daemon, and one bound covers its connect, request and reply, so a hook
//! that runs it stays fast; a hook appends `|| true` so that no failure blocks a prompt.
use super::transport::{checked_reply, daemon_request, socket_path};
use crate::EventsPendingArgs;
use anyhow::{Result, ensure};
use std::time::{Duration, Instant};
use trellis::{daemon::client, mcp::event_prompt};

/// The whole exchange with the daemon, from connect to reply.
const EVENTS_PENDING_BOUND: Duration = Duration::from_secs(2);

pub(crate) fn events_pending(args: &EventsPendingArgs) -> Result<()> {
    use std::io::Write;
    ensure!(
        event_prompt::valid_session_id(&args.session),
        event_prompt::SESSION_INVALID
    );
    let (_roots, identity) = args.workspace.resolve_unattached()?;
    let request = daemon_request(
        "events_pending",
        serde_json::json!({"session": args.session, "workspace": identity.root}),
    );
    let socket = socket_path()?;
    // One connect, no start: an absent daemon is `daemon_unavailable` at once. A poll marks
    // its events delivered, so it is never sent twice.
    let reply = client::call_until(
        &request,
        false,
        || std::os::unix::net::UnixStream::connect(&socket),
        Some(Instant::now() + EVENTS_PENDING_BOUND),
    )
    .map_err(|error| anyhow::anyhow!("{}", error.code()))?;
    let value = checked_reply(reply)?;
    let events = value["events"].as_array().cloned().unwrap_or_default();
    // With nothing pending, either format prints nothing.
    let mut out = Vec::new();
    if events.is_empty() {
        return Ok(());
    }
    if args.format == "json" {
        serde_json::to_writer(&mut out, &events)?;
        out.push(b'\n');
    } else {
        for event in &events {
            if let Some(message) = event["message"].as_str() {
                out.extend_from_slice(message.as_bytes());
                out.push(b'\n');
            }
        }
    }
    let mut stdout = std::io::stdout().lock();
    stdout.write_all(&out)?;
    stdout.flush()?;
    Ok(())
}
