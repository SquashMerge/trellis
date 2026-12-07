//! `trellis install`, `trellis uninstall` and `trellis doctor` (#1378): the CLI side of
//! [`trellis::agent_install`]. Install and uninstall plan first and write nothing when any
//! file fails to plan; they preview every change and ask once on a terminal (`--yes` skips
//! the question; without a terminal they refuse with `confirmation_required`). They write only
//! client files, never Trellis state, and need no daemon. Doctor is read-only and exits 0.
use super::transport::{daemon_request, socket_path};
use crate::{AgentArgs, DoctorArgs};
use anyhow::{Result, anyhow, bail};
use std::io::{BufRead, IsTerminal, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use trellis::agent_install::{
    self as install, AGENTS_REQUIRED, Action, CONFIRMATION_REQUIRED, Client, Env, INSTALL_DECLINED,
    NO_AGENTS_DETECTED, Request, SCOPE_UNSUPPORTED, Scope, doctor, hooks::Hook,
};
use trellis::daemon::client;
use trellis::store::topology::WorkspaceIdentity;

/// The whole doctor exchange with the daemon, from connect to reply.
const HOOK_STATUS_BOUND: Duration = Duration::from_secs(2);

fn checkout(explicit: Option<&std::path::Path>, required: bool) -> Result<Option<PathBuf>> {
    let cwd = std::env::current_dir()?;
    match WorkspaceIdentity::discover_unattached(explicit, &cwd) {
        Ok(identity) => Ok(Some(identity.root)),
        Err(error) if required || explicit.is_some() => Err(error),
        Err(_) => Ok(None),
    }
}

fn write_stdout(text: &str) -> Result<()> {
    let mut stdout = std::io::stdout().lock();
    stdout.write_all(text.as_bytes())?;
    Ok(stdout.flush()?)
}

/// Ask once on the terminal; refuse without one.
fn confirm(action: Action) -> Result<()> {
    let stdin = std::io::stdin();
    if !stdin.is_terminal() {
        bail!(
            "{CONFIRMATION_REQUIRED}: stdin is not a terminal; pass --yes to apply the plan, or \
             --dry-run to see it; nothing was written"
        );
    }
    let mut stderr = std::io::stderr();
    let verb = match action {
        Action::Install => "Install",
        Action::Uninstall => "Uninstall",
    };
    write!(stderr, "{verb}? [y/N] ")?;
    stderr.flush()?;
    let mut answer = String::new();
    stdin.lock().read_line(&mut answer)?;
    if !matches!(answer.trim(), "y" | "Y" | "yes" | "YES" | "Yes") {
        bail!("{INSTALL_DECLINED}: nothing was written");
    }
    Ok(())
}

/// The hooks `trellis install` was asked for, and the grade hook's mode.
#[derive(Default)]
pub(crate) struct RequestedHooks {
    hooks: Vec<Hook>,
    fail_on_new: Option<bool>,
}

/// `--hooks [events,grade]` (bare: every hook) and `--fail-on`, which needs the grade hook.
pub(crate) fn requested_hooks(
    hooks: Option<&[String]>,
    fail_on: Option<&str>,
) -> Result<RequestedHooks> {
    let mut chosen: Vec<Hook> = match hooks {
        None => Vec::new(),
        Some([]) => Hook::ALL.to_vec(),
        Some(names) => names
            .iter()
            .map(|name| Hook::parse(name).ok_or_else(|| anyhow!("invalid_request: hook {name}")))
            .collect::<Result<_>>()?,
    };
    chosen.sort();
    chosen.dedup();
    if fail_on.is_some() && !chosen.contains(&Hook::Grade) {
        bail!(
            "invalid_request: --fail-on applies to the grade hook; pass --hooks grade (or a bare \
             --hooks); nothing was written"
        );
    }
    Ok(RequestedHooks {
        hooks: chosen,
        fail_on_new: fail_on.map(|mode| mode == "new"),
    })
}

pub(crate) fn agents_command(
    action: Action,
    args: &AgentArgs,
    hooks: RequestedHooks,
) -> Result<()> {
    let env = Env::from_process().map_err(|error| anyhow!(error))?;
    let running = std::env::current_exe()?;
    let scope = if args.global {
        Scope::Global
    } else {
        Scope::Project
    };
    let checkout = checkout(args.workspace.workspace.as_deref(), scope == Scope::Project)?;
    if args.yes && args.agents.is_none() {
        bail!(
            "{AGENTS_REQUIRED}: --yes needs --agents, so a script never picks up a newly detected \
             client; nothing was written"
        );
    }
    let (trellis, trellis_warnings) = install::registered_trellis(&env, &running);
    let mut request = Request {
        action,
        scope,
        clients: Vec::new(),
        hooks: hooks.hooks,
        fail_on_new: hooks.fail_on_new,
        checkout,
        trellis,
    };
    let mut notes = Vec::new();
    let detected = args.agents.is_none();
    let mut clients: Vec<Client> = match &args.agents {
        Some(names) => names
            .iter()
            .map(|name| Client::parse(name).ok_or_else(|| anyhow!("invalid_request: agent {name}")))
            .collect::<Result<_>>()?,
        None => match action {
            Action::Install => install::detect(&env, request.checkout.as_deref()),
            Action::Uninstall => install::installed(&env, &request),
        },
    };
    clients.sort();
    clients.dedup();
    if scope == Scope::Global {
        for client in clients.clone() {
            if let Some(reason) = client.no_global() {
                if !detected {
                    bail!(
                        "{SCOPE_UNSUPPORTED}: --global is not available for {}: {reason}; nothing \
                         was written",
                        client.as_str()
                    );
                }
                notes.push(format!("{} has no user scope: {reason}", client.display()));
                clients.retain(|other| *other != client);
            }
        }
    }
    if !request.hooks.is_empty() {
        for client in &clients {
            if !client.has_hooks() {
                notes.push(format!(
                    "{}: no hooks in this version; only Claude Code and Codex get them",
                    client.display()
                ));
            }
        }
    }
    if clients.is_empty() {
        if action == Action::Install {
            bail!(
                "{NO_AGENTS_DETECTED}: no coding agent client found in the checkout or on PATH; \
                 pass --agents; nothing was written"
            );
        }
        return finish(args, &request, None, detected, &notes, None);
    }
    request.clients = clients;
    let mut plan = install::plan(&env, &request);
    if !plan.errors.is_empty() {
        let all: Vec<String> = plan
            .errors
            .iter()
            .map(|error| error.error.clone())
            .collect();
        bail!("{}; nothing was written", all.join("; "));
    }
    plan.warnings.splice(0..0, trellis_warnings);
    if plan.is_empty() || args.dry_run {
        return finish(args, &request, Some(&plan), detected, &notes, None);
    }
    if args.json && !args.yes {
        // JSON is for scripts: print the plan and refuse; a script applies it with --yes.
        finish(args, &request, Some(&plan), detected, &notes, None)?;
        bail!(
            "{CONFIRMATION_REQUIRED}: --json prints the plan without asking; pass --yes to apply \
             it; nothing was written"
        );
    }
    if !args.json {
        // The preview, with tracked files flagged, comes before the question.
        write_stdout(&preview(&request, &plan, detected, &notes))?;
    }
    if !args.yes {
        confirm(action)?;
    }
    let applied = install::apply(&plan, &mut |_path| {
        #[cfg(feature = "test-support")]
        test_change_before_commit(_path);
    })
    .map_err(|error| anyhow!(error))?;
    finish(
        args,
        &request,
        Some(&plan),
        detected,
        &notes,
        Some(&applied),
    )
}

/// Test hook: append to the file named by `TRELLIS_TEST_INSTALL_CHANGE_BEFORE_COMMIT` just
/// before install re-reads it, as a client saving its settings would.
#[cfg(feature = "test-support")]
fn test_change_before_commit(path: &std::path::Path) {
    if let Some(target) = std::env::var_os("TRELLIS_TEST_INSTALL_CHANGE_BEFORE_COMMIT")
        && std::path::Path::new(&target) == path
    {
        let _ = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(path)
            .and_then(|mut file| file.write_all(b"\n"));
    }
}

fn preview(request: &Request, plan: &install::Plan, detected: bool, notes: &[String]) -> String {
    let mut out = String::new();
    if detected {
        let names: Vec<&str> = request
            .clients
            .iter()
            .map(|client| client.as_str())
            .collect();
        out.push_str(&format!(
            "Detected agents: {} (pass --agents to choose)\n",
            names.join(", ")
        ));
    }
    for note in notes {
        out.push_str(&format!("note: {note}\n"));
    }
    out.push_str(&install::render_preview(request, plan));
    out
}

/// Print the outcome: the preview (or "nothing to change") and what was applied.
fn finish(
    args: &AgentArgs,
    request: &Request,
    plan: Option<&install::Plan>,
    detected: bool,
    notes: &[String],
    applied: Option<&install::Applied>,
) -> Result<()> {
    let empty = plan.is_none_or(install::Plan::is_empty);
    if args.json {
        let mut value = match plan {
            Some(plan) => install::plan_json(request, plan),
            None => {
                serde_json::json!({"action": request.action, "scope": request.scope, "agents": []})
            }
        };
        value["detected"] = serde_json::json!(detected);
        value["notes"] = serde_json::json!(notes);
        value["dryRun"] = serde_json::json!(args.dry_run);
        value["nothingToChange"] = serde_json::json!(empty);
        value["applied"] = serde_json::to_value(applied)?;
        value["confirmationRequired"] =
            serde_json::json!(!empty && !args.dry_run && applied.is_none());
        let mut text = serde_json::to_string_pretty(&value)?;
        text.push('\n');
        return write_stdout(&text);
    }
    if applied.is_none() {
        let mut out = match plan {
            Some(plan) if !empty => preview(request, plan, detected, notes),
            _ => {
                let mut out = String::new();
                for note in notes {
                    out.push_str(&format!("note: {note}\n"));
                }
                if let Some(plan) = plan {
                    for warning in &plan.warnings {
                        out.push_str(&format!("warning: {warning}\n"));
                    }
                }
                out
            }
        };
        if empty {
            out.push_str("Nothing to change.\n");
        } else if args.dry_run {
            out.push_str("\nDry run: nothing was written.\n");
        }
        return write_stdout(&out);
    }
    let applied = applied.expect("applied");
    let mut out = String::new();
    for path in &applied.written {
        out.push_str(&format!("wrote {}\n", path.display()));
    }
    for path in &applied.deleted {
        out.push_str(&format!("deleted {}\n", path.display()));
    }
    for command in &applied.ran {
        out.push_str(&format!("ran {command}\n"));
    }
    for command in &applied.printed {
        out.push_str(&format!("run this yourself: {command}\n"));
    }
    if let Some(plan) = plan
        && !plan.next_steps.is_empty()
    {
        out.push_str("Next:\n");
        for step in &plan.next_steps {
            out.push_str(&format!("- {step}\n"));
        }
    }
    write_stdout(&out)
}

/// The daemon's answer about the checkout's events hook sessions (amendment A2) and grade hook
/// turn baselines (#1375). Never starts the daemon; one deadline bounds the exchange.
fn hook_status(checkout: Option<&std::path::Path>) -> doctor::HookStatus {
    let Some(checkout) = checkout else {
        return doctor::HookStatus::Unavailable("no checkout selected".into());
    };
    let socket = match socket_path() {
        Ok(socket) => socket,
        Err(error) => return doctor::HookStatus::Unavailable(format!("{error:#}")),
    };
    let request = daemon_request(
        "events_hook_status",
        serde_json::json!({"workspace": checkout}),
    );
    let deadline = Instant::now() + HOOK_STATUS_BOUND;
    match client::call_until(
        &request,
        true,
        || client::connect_until(&socket, deadline),
        Some(deadline),
    ) {
        Err(client::CallError::DaemonUnavailable) => doctor::HookStatus::DaemonNotRunning,
        Err(error) => doctor::HookStatus::Unavailable(error.code().into()),
        Ok(reply) => match reply.payload.get("result") {
            Some(result) => doctor::HookStatus::Reported {
                sessions: result["hookSessions"].as_u64().unwrap_or(0),
                newest_poll_age_sec: result["newestPollAgeSec"].as_u64(),
                turn_baselines: result["turnBaselines"].as_u64().unwrap_or(0),
                newest_grade_age_sec: result["newestGradeAgeSec"].as_u64(),
            },
            None => doctor::HookStatus::Unavailable(
                reply.payload["error"]
                    .as_str()
                    .unwrap_or("invalid daemon reply")
                    .to_owned(),
            ),
        },
    }
}

pub(crate) fn doctor_command(args: &DoctorArgs) -> Result<()> {
    let env = Env::from_process().map_err(|error| anyhow!(error))?;
    let running = std::env::current_exe()?;
    let checkout = checkout(args.workspace.workspace.as_deref(), false)?;
    let hook = hook_status(checkout.as_deref());
    let report = doctor::report(&env, checkout.as_deref(), &running, hook);
    if args.json {
        let mut text = serde_json::to_string_pretty(&report)?;
        text.push('\n');
        write_stdout(&text)
    } else {
        write_stdout(&doctor::render(&report))
    }
}
