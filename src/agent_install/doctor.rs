//! `trellis doctor` (#1378): a read-only report on how agents are set up to use Trellis. Its
//! agent section is the install planner run for every client in both scopes, so "doctor is
//! clean" means "install would change nothing" for the clients that have Trellis entries. It
//! compares registered paths and never executes a registered command; it writes nothing and
//! needs no daemon.
use super::{
    Action, Client, Env, Item, ItemKind, ItemState, Request, Scope, claude_imports_agents_md,
    claude_route_blocker, hooks::Hook, plan, registered_trellis,
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// What the daemon reports about the checkout's events hook sessions (amendment A2) and grade
/// hook turn baselines (#1375), or why it could not be asked.
pub enum HookStatus {
    Reported {
        sessions: u64,
        newest_poll_age_sec: Option<u64>,
        turn_baselines: u64,
        newest_grade_age_sec: Option<u64>,
    },
    DaemonNotRunning,
    Unavailable(String),
}

fn executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// Whether Claude Code's settings switch every hook off, after its precedence: the
/// checkout's `settings.local.json`, then its `settings.json`, then the user's.
fn claude_hooks_disabled(env: &Env, checkout: Option<&Path>) -> bool {
    let mut layers = Vec::new();
    if let Some(checkout) = checkout {
        layers.push(checkout.join(".claude/settings.local.json"));
        layers.push(checkout.join(".claude/settings.json"));
    }
    layers.push(env.home.join(".claude/settings.json"));
    for layer in layers {
        let Some(text) = super::read_text(&layer) else {
            continue;
        };
        if let Ok(value) = super::jsonc_edit::value(&text)
            && let Some(disabled) = value.get("disableAllHooks").and_then(Value::as_bool)
        {
            return disabled;
        }
    }
    false
}

fn item_json(item: &Item, running: &Path) -> Value {
    let mut value = json!({
        "kind": item.kind,
        "path": item.path,
        "state": item.state,
    });
    if let (Some(hook), Some(event)) = (item.hook, item.event) {
        value["hook"] = json!(hook);
        value["event"] = json!(event);
    }
    if let Some(fail_on) = item.fail_on {
        value["failOn"] = json!(fail_on);
    }
    if let Some(command) = &item.command {
        let path = PathBuf::from(command);
        value["command"] = json!(command);
        value["commandExecutable"] = json!(path.is_absolute() && executable(&path));
        value["commandIsRunningTrellis"] = json!(
            path.canonicalize().ok().is_some()
                && path.canonicalize().ok() == running.canonicalize().ok()
        );
    }
    value
}

/// The client's part of one scope's report.
fn client_report(
    client: Client,
    scope: Scope,
    items: &[&Item],
    env: &Env,
    checkout: Option<&Path>,
    running: &Path,
    errors: &[Value],
) -> (Value, bool) {
    let installed = items.iter().any(|item| {
        item.kind == ItemKind::Mcp
            && matches!(item.state, ItemState::Current | ItemState::Different)
    });
    let mut notes: Vec<String> = Vec::new();
    // A hook install didn't ask for is absent, not stale; a grade hook with only some of its
    // handlers can't grade every turn, so a missing one is stale.
    let grade = |present: bool| {
        items.iter().any(|item| {
            item.kind == ItemKind::Hook
                && item.hook == Some(Hook::Grade)
                && (item.state != ItemState::Absent) == present
        })
    };
    let grade_partial = grade(true) && grade(false);
    let stale = grade_partial
        || items.iter().any(|item| match item.kind {
            ItemKind::Hook => item.state == ItemState::Different,
            _ => item.state != ItemState::Current,
        });
    let clean = !installed || (!stale && errors.is_empty());
    if installed {
        for item in items {
            if item.kind == ItemKind::Mcp
                && let Some(command) = &item.command
                && !executable(Path::new(command))
            {
                notes.push(format!(
                    "the registered command {command} is not an executable file"
                ));
            }
        }
        let hook_present = items
            .iter()
            .any(|item| item.kind == ItemKind::Hook && item.state != ItemState::Absent);
        match client {
            Client::Claude => {
                if scope == Scope::Project
                    && let Some(checkout) = checkout
                {
                    match claude_route_blocker(checkout, &env.home) {
                        Some(file) => notes.push(format!(
                            "{} makes Claude Code skip AGENTS.md, so its instructions are in .claude/rules/trellis.md",
                            file.display()
                        )),
                        None if !claude_imports_agents_md(checkout, &env.home) => notes.push(
                            "Claude Code reads AGENTS.md directly only from v2.1.277, with the default Project instructions setting and its built-in AGENTS.md plugin enabled; doctor can't check those. Otherwise import it from a CLAUDE.md (@AGENTS.md)".into(),
                        ),
                        None => {}
                    }
                }
                if hook_present && claude_hooks_disabled(env, checkout) {
                    notes.push(
                        "disableAllHooks is in effect, so the Trellis hooks don't run".into(),
                    );
                }
                if scope == Scope::Global
                    && items
                        .iter()
                        .any(|item| item.kind == ItemKind::Mcp && item.state == ItemState::Unknown)
                {
                    notes.push(
                        "~/.claude.json could not be read, so the user-scope MCP entry is unknown"
                            .into(),
                    );
                }
            }
            Client::Codex if hook_present => notes.push(
                "Codex runs a hook only once it is trusted in /hooks; doctor can't read that trust"
                    .into(),
            ),
            _ => {}
        }
        if grade_partial {
            notes.push(
                "the grade hook needs all its handlers (UserPromptSubmit and Stop, and for Claude Code SubagentStart and SubagentStop); trellis install --hooks grade adds the missing ones".into(),
            );
        }
        if scope == Scope::Global {
            notes.push("user scope relies on the client starting the server in the checkout; doctor can't check that".into());
        }
    }
    let report = json!({
        "client": client,
        "installed": installed,
        "clean": clean,
        "items": items.iter().map(|item| item_json(item, running)).collect::<Vec<_>>(),
        "notes": notes,
    });
    (report, clean)
}

/// The doctor report. `running` is the running executable; `hook` is the daemon's answer
/// about the checkout's hook sessions.
pub fn report(env: &Env, checkout: Option<&Path>, running: &Path, hook: HookStatus) -> Value {
    let (trellis, trellis_warnings) = registered_trellis(env, running);
    let mut clean = true;
    let mut scopes = Vec::new();
    for scope in [Scope::Project, Scope::Global] {
        if scope == Scope::Project && checkout.is_none() {
            scopes.push(json!({"scope": scope, "skipped": "no checkout selected"}));
            continue;
        }
        let request = Request {
            action: Action::Install,
            scope,
            clients: Client::ALL.to_vec(),
            hooks: Hook::ALL.to_vec(),
            fail_on_new: None,
            checkout: checkout.map(Path::to_path_buf),
            trellis: trellis.clone(),
        };
        let planned = plan(env, &request);
        let errors: Vec<Value> = planned
            .errors
            .iter()
            .map(|error| json!({"path": error.path, "error": error.error}))
            .collect();
        let mut clients = Vec::new();
        for client in Client::ALL {
            if scope == Scope::Global && client.no_global().is_some() {
                continue;
            }
            let items: Vec<&Item> = planned
                .items
                .iter()
                .filter(|item| item.client == client)
                .collect();
            let (mut report, mut client_clean) =
                client_report(client, scope, &items, env, checkout, running, &errors);
            // Another config that the client prefers registers a different entry.
            for (_, path) in planned.shadowed.iter().filter(|(c, _)| *c == client) {
                if let Some(notes) = report["notes"].as_array_mut() {
                    notes.push(json!(format!(
                        "{} also registers trellis and may take precedence",
                        path.display()
                    )));
                }
                if report["installed"] == true {
                    client_clean = false;
                    report["clean"] = json!(false);
                }
            }
            clean &= client_clean;
            clients.push(report);
        }
        clean &= errors.is_empty();
        scopes.push(json!({
            "scope": scope,
            "clients": clients,
            "errors": errors,
            "warnings": planned.warnings,
        }));
    }
    let (events_hook, grade_hook) = match hook {
        HookStatus::Reported {
            sessions,
            newest_poll_age_sec,
            turn_baselines,
            newest_grade_age_sec,
        } => (
            json!({
                "state": if sessions > 0 { "polled" } else { "never_polled" },
                "hookSessions": sessions,
                "newestPollAgeSec": newest_poll_age_sec,
            }),
            json!({
                "state": match (turn_baselines, newest_grade_age_sec) {
                    (0, _) => "never_recorded",
                    (_, None) => "recorded",
                    (_, Some(_)) => "graded",
                },
                "turnBaselines": turn_baselines,
                "newestGradeAgeSec": newest_grade_age_sec,
            }),
        ),
        HookStatus::DaemonNotRunning => (
            json!({"state": "daemon_not_running"}),
            json!({"state": "daemon_not_running"}),
        ),
        HookStatus::Unavailable(reason) => (
            json!({"state": "unavailable", "reason": reason}),
            json!({"state": "unavailable", "reason": reason}),
        ),
    };
    json!({
        "trellis": {"path": trellis, "running": running, "warnings": trellis_warnings},
        "checkout": checkout,
        "scopes": scopes,
        "eventsHook": events_hook,
        "gradeHook": grade_hook,
        "clean": clean,
    })
}

/// The report as text.
pub fn render(report: &Value) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "trellis: {}\n",
        report["trellis"]["path"].as_str().unwrap_or("?")
    ));
    for warning in report["trellis"]["warnings"]
        .as_array()
        .into_iter()
        .flatten()
    {
        out.push_str(&format!("  warning: {}\n", warning.as_str().unwrap_or("")));
    }
    for scope in report["scopes"].as_array().into_iter().flatten() {
        let name = match scope["scope"].as_str() {
            Some("global") => "user",
            other => other.unwrap_or("?"),
        };
        if let Some(skipped) = scope["skipped"].as_str() {
            out.push_str(&format!("\n{name} scope: skipped ({skipped})\n"));
            continue;
        }
        out.push_str(&format!("\n{name} scope:\n"));
        for client in scope["clients"].as_array().into_iter().flatten() {
            let label =
                Client::parse(client["client"].as_str().unwrap_or("")).map_or("?", Client::display);
            let status = match (client["installed"].as_bool(), client["clean"].as_bool()) {
                (Some(false), _) => "not installed",
                (_, Some(true)) => "ok",
                _ => "install would change it",
            };
            out.push_str(&format!("  {label}: {status}\n"));
            if client["installed"] == true {
                for item in client["items"].as_array().into_iter().flatten() {
                    let mut kind = item["kind"].as_str().unwrap_or("").to_owned();
                    if let (Some(hook), Some(event)) =
                        (item["hook"].as_str(), item["event"].as_str())
                    {
                        kind = format!("{kind} {hook} {event}");
                    }
                    let mode = match item["failOn"].as_str() {
                        Some("new") if item["state"] != "absent" => " (fail-on new)",
                        _ => "",
                    };
                    out.push_str(&format!(
                        "    {kind} {}: {}{mode}\n",
                        item["path"].as_str().unwrap_or(""),
                        item["state"].as_str().unwrap_or("")
                    ));
                }
            }
            for note in client["notes"].as_array().into_iter().flatten() {
                out.push_str(&format!("    note: {}\n", note.as_str().unwrap_or("")));
            }
        }
        for error in scope["errors"].as_array().into_iter().flatten() {
            out.push_str(&format!(
                "  error: {}\n",
                error["error"].as_str().unwrap_or("")
            ));
        }
        for warning in scope["warnings"].as_array().into_iter().flatten() {
            out.push_str(&format!("  warning: {}\n", warning.as_str().unwrap_or("")));
        }
    }
    let hook = &report["eventsHook"];
    out.push_str("\nevents hook: ");
    out.push_str(&match hook["state"].as_str() {
        Some("polled") => match hook["newestPollAgeSec"].as_u64() {
            Some(age) => format!(
                "{} session(s); last polled {age} s ago\n",
                hook["hookSessions"]
            ),
            None => "polled\n".to_owned(),
        },
        Some("never_polled") => "never polled since the daemon started\n".to_owned(),
        Some("daemon_not_running") => "the daemon isn't running, so it can't say\n".to_owned(),
        _ => format!(
            "unavailable ({})\n",
            hook["reason"].as_str().unwrap_or("unknown")
        ),
    });
    let grade = &report["gradeHook"];
    out.push_str("grade hook: ");
    out.push_str(&match grade["state"].as_str() {
        Some("graded") => format!(
            "{} turn(s) recorded; last grade attempt {} s ago\n",
            grade["turnBaselines"], grade["newestGradeAgeSec"]
        ),
        Some("recorded") => format!(
            "{} turn(s) recorded; no grade attempted yet\n",
            grade["turnBaselines"]
        ),
        Some("never_recorded") => "no turn recorded since the daemon started\n".to_owned(),
        Some("daemon_not_running") => "the daemon isn't running, so it can't say\n".to_owned(),
        _ => format!(
            "unavailable ({})\n",
            grade["reason"].as_str().unwrap_or("unknown")
        ),
    });
    let any_installed = report["scopes"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|scope| scope["clients"].as_array().into_iter().flatten())
        .any(|client| client["installed"] == true);
    if !any_installed {
        out.push_str(
            "\ndoctor: no agent is set up to use Trellis yet; trellis install sets one up\n",
        );
        return out;
    }
    out.push_str(if report["clean"] == true {
        "\ndoctor: clean (install would change nothing)\n"
    } else {
        "\ndoctor: install would change something; run trellis install to preview it\n"
    });
    out
}
