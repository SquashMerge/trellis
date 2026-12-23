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

/// The most a hook's JSON input may hold.
const HOOK_INPUT_MAX_BYTES: u64 = 64 * 1024;

/// The typed refusal of hook input without a valid `session_id`.
const HOOK_INPUT_INVALID: &str = "invalid_request: the hook input must be a JSON object of at most 64 KiB whose session_id is 1 to 128 bytes of printable ASCII";

/// The session ID in a client hook's JSON input (#1378, amendment A1).
fn hook_input_session(input: impl std::io::Read) -> Result<String> {
    use std::io::Read;
    let mut bytes = Vec::new();
    input
        .take(HOOK_INPUT_MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| anyhow::anyhow!(HOOK_INPUT_INVALID))?;
    ensure!(
        bytes.len() as u64 <= HOOK_INPUT_MAX_BYTES,
        HOOK_INPUT_INVALID
    );
    let value: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| anyhow::anyhow!(HOOK_INPUT_INVALID))?;
    let session = value
        .get("session_id")
        .and_then(serde_json::Value::as_str)
        .filter(|session| event_prompt::valid_session_id(session))
        .ok_or_else(|| anyhow::anyhow!(HOOK_INPUT_INVALID))?;
    Ok(session.to_owned())
}

pub(crate) fn events_pending(args: &EventsPendingArgs) -> Result<()> {
    use std::io::Write;
    let session = match &args.session {
        Some(session) => session.clone(),
        None => hook_input_session(std::io::stdin().lock())?,
    };
    ensure!(
        event_prompt::valid_session_id(&session),
        event_prompt::SESSION_INVALID
    );
    let (_roots, identity) = args.workspace.resolve_unattached()?;
    let mut payload = serde_json::json!({"session": session, "workspace": identity.root});
    if let Some(tool_set) = args.tools {
        payload["toolSet"] = serde_json::to_value(tool_set)?;
    }
    let request = daemon_request("events_pending", payload);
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

#[cfg(test)]
mod hook_input_tests {
    use super::*;

    #[test]
    fn the_session_comes_from_the_hook_inputs_session_id() {
        let input = br#"{"session_id":"abc-123","cwd":"/x","hook_event_name":"UserPromptSubmit","prompt":"hi"}"#;
        assert_eq!(hook_input_session(&input[..]).unwrap(), "abc-123");
    }

    #[test]
    fn input_without_a_valid_session_id_is_invalid_request() {
        let long = format!(r#"{{"session_id":"{}"}}"#, "s".repeat(129));
        let oversized = format!(
            r#"{{"session_id":"a","pad":"{}"}}"#,
            "x".repeat(HOOK_INPUT_MAX_BYTES as usize)
        );
        for input in [
            "",
            "not json",
            "[]",
            r#"{"cwd":"/x"}"#,
            r#"{"session_id":7}"#,
            r#"{"session_id":""}"#,
            "{\"session_id\":\"a\\u0007b\"}",
            long.as_str(),
            oversized.as_str(),
        ] {
            let error = hook_input_session(input.as_bytes())
                .unwrap_err()
                .to_string();
            assert!(
                error.starts_with("invalid_request: "),
                "{input:.40}: {error}"
            );
        }
    }
}
