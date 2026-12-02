//! `trellis events pending` (#1463): run by a client's prompt hook, it prints the Trellis
//! events not yet delivered to that client session, so they reach the agent's next prompt.
//! It never starts the daemon, and one deadline covers its connect, request and reply, so a
//! hook that runs it returns within that bound; a hook appends `|| true` so that no failure
//! blocks a prompt.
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
    // One deadline bounds the whole exchange: the one connect (a single non-blocking attempt,
    // so a full accept queue fails it at once), the request write and every reply read. No
    // daemon is started, and nothing is sent past the deadline. An absent or unreachable
    // daemon is `daemon_unavailable` before anything is sent; once the
    // request may have been delivered, a missing reply is `outcome_unknown`. A poll marks its
    // events delivered, so it is never sent twice.
    let deadline = Instant::now() + EVENTS_PENDING_BOUND;
    let reply = client::call_until(
        &request,
        false,
        || client::connect_until(&socket, deadline),
        Some(deadline),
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
