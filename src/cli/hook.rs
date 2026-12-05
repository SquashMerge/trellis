//! `trellis hook grade` (#1375): run by a client's prompt and stop hooks, it grades each agent
//! turn against the rules. The prompt hook records the turn's baseline in the daemon and prints
//! nothing; the stop hook diffs the settled head with it and prints the client's hook JSON, or
//! nothing when the turn changed no deviation. It never starts the daemon, one deadline covers
//! its connect, request and reply, and it exits 0 whatever happens: a turn is never failed
//! because it could not be checked.
use super::transport::{daemon_request, socket_path};
use crate::HookGradeArgs;
use serde_json::Value;
use std::path::Path;
use std::time::{Duration, Instant};
use trellis::daemon::{
    client,
    hook_turn::{self as turn, BEGIN_BOUND, Client, FailOn, HookInput, Phase, Reason, TurnArgs},
};
use trellis::store::topology::WorkspaceIdentity;

/// The checkout a hook grades: the nearest Git checkout of the input's `cwd`, which follows a
/// session into a worktree, or `--workspace` when the input has no `cwd`.
fn checkout(input: &HookInput, workspace: Option<&Path>) -> Option<String> {
    let identity = match (&input.cwd, workspace) {
        (Some(cwd), _) => WorkspaceIdentity::discover_unattached(None, cwd),
        (None, Some(workspace)) => {
            WorkspaceIdentity::discover_unattached(Some(workspace), workspace)
        }
        (None, None) => {
            let cwd = std::env::current_dir().ok()?;
            WorkspaceIdentity::discover_unattached(None, &cwd)
        }
    }
    .ok()?;
    identity.root.to_str().map(str::to_owned)
}

/// One `hook_turn` exchange by `deadline`: the outcome, typed whatever happens.
fn exchange(root: String, args: &TurnArgs, deadline: Instant) -> Value {
    let Ok(socket) = socket_path() else {
        return turn::not_checked(Reason::DaemonUnavailable, None);
    };
    let request = daemon_request(
        "hook_turn",
        serde_json::json!({"workspace": root, "args": args.to_value()}),
    );
    // As `events pending`: one non-blocking connect, no daemon start, and nothing sent once the
    // deadline has passed. A turn may record a baseline, so the request is never sent twice.
    let reply = match client::call_until(
        &request,
        false,
        || client::connect_until(&socket, deadline),
        Some(deadline),
    ) {
        Ok(reply) => reply,
        Err(client::CallError::DaemonUnavailable) => {
            return turn::not_checked(Reason::DaemonUnavailable, None);
        }
        Err(client::CallError::DeadlineExceeded) => {
            return turn::not_checked(Reason::Timeout, None);
        }
        Err(client::CallError::OutcomeUnknown) => {
            return turn::not_checked(Reason::OutcomeUnknown, None);
        }
    };
    if let Some(error) = reply.payload.get("error").and_then(Value::as_str) {
        let reason = Reason::of_error(error);
        let detail = (reason == Reason::Failed).then(|| {
            error
                .split(':')
                .next()
                .unwrap_or_default()
                .trim()
                .to_owned()
        });
        return turn::not_checked(reason, detail);
    }
    match reply.payload.get("result") {
        Some(result) if result.get("outcome").is_some() => result.clone(),
        _ => turn::not_checked(Reason::Failed, Some("invalid daemon reply".into())),
    }
}

/// The outcome of this hook run, and the hook event it answers.
fn outcome(args: &HookGradeArgs, wait: Duration) -> (Option<Phase>, String, Value) {
    let started = Instant::now();
    let Some(input) = turn::read_input(std::io::stdin().lock()) else {
        return (
            None,
            String::new(),
            turn::not_checked(Reason::InvalidInput, None),
        );
    };
    let phase = Phase::of_event(&input.event);
    let invalid = |phase| {
        (
            phase,
            input.event.clone(),
            turn::not_checked(Reason::InvalidInput, None),
        )
    };
    let Some(phase) = phase else {
        return invalid(None);
    };
    let Some(root) = checkout(&input, args.workspace.as_deref()) else {
        return invalid(Some(phase));
    };
    let wait = match phase {
        Phase::Begin => BEGIN_BOUND,
        Phase::Grade => wait,
    };
    let turn_args = TurnArgs {
        phase,
        session: input.session.clone(),
        turn: input.turn.clone(),
        agent: input.agent.clone(),
        wait,
    };
    (
        Some(phase),
        input.event.clone(),
        exchange(root, &turn_args, started + wait),
    )
}

pub(crate) fn hook_grade(args: &HookGradeArgs) {
    use std::io::Write;
    let client = match args.client.as_str() {
        "codex" => Client::Codex,
        _ => Client::Claude,
    };
    let fail_on = match args.fail_on.as_str() {
        "new" => FailOn::New,
        _ => FailOn::None,
    };
    let (phase, event, mut outcome) = outcome(args, Duration::from_secs(args.wait_secs));
    // Begin prints nothing, whatever happened: grade then reports `no_baseline`.
    let output = (phase != Some(Phase::Begin))
        .then(|| turn::envelope(&outcome, client, fail_on, &event, args.wait_secs))
        .flatten();
    let printed = if args.format == "json" {
        outcome["output"] = output.unwrap_or(Value::Null);
        Some(outcome)
    } else {
        output
    };
    if let Some(printed) = printed {
        // A closed stdout cannot fail the turn either.
        let mut stdout = std::io::stdout().lock();
        let _ = writeln!(stdout, "{printed}");
        let _ = stdout.flush();
    }
}
