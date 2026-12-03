//! Prompt hooks `trellis install --hooks` writes (#1378): only #1463's events hook, for
//! Claude Code and Codex, whose `UserPromptSubmit` hooks share one JSON shape. Hook arrays
//! have no ID field, so a Trellis hook is the handler whose command ends with its marker, a
//! trailing shell comment such as `# trellis:events`. Install owns a group only when the group
//! holds just its handler; in a group the user shares, it edits only its handler.
use super::jsonc_edit::{self, Seg};
use serde_json::{Value, json};
use std::path::Path;

/// The client event the events hook runs on.
pub const EVENT: &str = "UserPromptSubmit";
/// The marker that identifies the events hook.
pub const EVENTS_MARKER: &str = "# trellis:events";
/// The hook's timeout in seconds, as the quickstart documents it.
pub const TIMEOUT_SECS: u64 = 10;

/// `text` quoted for `sh` when it needs quoting.
pub fn shell_quote(text: &str) -> String {
    let plain = !text.is_empty()
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/._-+:=@%,".contains(&b));
    if plain {
        text.to_owned()
    } else {
        format!("'{}'", text.replace('\'', r"'\''"))
    }
}

/// How the hook names its checkout.
pub enum Workspace<'a> {
    /// An absolute checkout, quoted.
    Path(&'a Path),
    /// A shell expression the client expands, such as `"$CLAUDE_PROJECT_DIR"`.
    Expression(&'a str),
    /// None: the hook runs in the session's checkout.
    Cwd,
}

/// The events hook's command. It reads the client's session ID from the hook input (A1), and
/// `|| true` keeps a missing daemon from ever blocking a prompt. The text stays stable across
/// Trellis versions, because Codex ties a hook's trust to its hash.
pub fn events_command(trellis: &Path, workspace: Workspace) -> String {
    let mut command = format!(
        "{} events pending --hook-input",
        shell_quote(&trellis.to_string_lossy())
    );
    match workspace {
        Workspace::Path(path) => {
            command.push_str(" --workspace ");
            command.push_str(&shell_quote(&path.to_string_lossy()));
        }
        Workspace::Expression(expression) => {
            command.push_str(" --workspace ");
            command.push_str(expression);
        }
        Workspace::Cwd => {}
    }
    command.push_str(" 2>/dev/null || true ");
    command.push_str(EVENTS_MARKER);
    command
}

/// The hook handler install writes.
pub fn handler(command: &str) -> Value {
    json!({"type": "command", "command": command, "timeout": TIMEOUT_SECS})
}

fn handler_has_marker(handler: &Value, marker: &str) -> bool {
    handler
        .get("command")
        .and_then(Value::as_str)
        .is_some_and(|command| command.trim_end().ends_with(marker))
}

/// The first `(group, handler)` whose command carries `marker`.
pub fn find(groups: &[Value], marker: &str) -> Option<(usize, usize)> {
    groups.iter().enumerate().find_map(|(group, value)| {
        value
            .get("hooks")
            .and_then(Value::as_array)?
            .iter()
            .position(|handler| handler_has_marker(handler, marker))
            .map(|handler| (group, handler))
    })
}

fn groups(value: &Value) -> Vec<Value> {
    value
        .get("hooks")
        .and_then(|hooks| hooks.get(EVENT))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// The handler carrying `marker` in a JSON settings value, if any.
pub fn json_hook(value: &Value, marker: &str) -> Option<Value> {
    let groups = groups(value);
    let (group, handler) = find(&groups, marker)?;
    Some(groups[group]["hooks"][handler].clone())
}

/// `text` (JSONC settings) with the hook carrying `marker` set to `hook`.
pub fn set_json(text: &str, marker: &str, hook: &Value) -> Result<String, String> {
    let current = jsonc_edit::value(text)?;
    let groups = groups(&current);
    match find(&groups, marker) {
        Some((group, handler)) => {
            if groups[group]["hooks"][handler] == *hook {
                return Ok(text.to_owned());
            }
            jsonc_edit::replace(
                text,
                &[
                    Seg::Key("hooks"),
                    Seg::Key(EVENT),
                    Seg::Index(group),
                    Seg::Key("hooks"),
                    Seg::Index(handler),
                ],
                hook.clone(),
            )
        }
        None => jsonc_edit::append(
            text,
            &[Seg::Key("hooks"), Seg::Key(EVENT)],
            json!({"hooks": [hook]}),
        ),
    }
}

/// `text` (JSONC settings) without the hooks carrying `marker`. A group left with no hook
/// goes, then the event's array and `hooks` when they are left empty.
pub fn remove_json(text: &str, marker: &str) -> Result<String, String> {
    let mut text = text.to_owned();
    loop {
        let groups = groups(&jsonc_edit::value(&text)?);
        let Some((group, handler)) = find(&groups, marker) else {
            return Ok(text);
        };
        // A comment in the group makes it the user's, whatever its value.
        let commented = jsonc_edit::has_comments_at(
            &text,
            &[Seg::Key("hooks"), Seg::Key(EVENT), Seg::Index(group)],
        );
        let only = owned_group(&groups[group]) && !commented;
        text = if only {
            jsonc_edit::remove(
                &text,
                &[Seg::Key("hooks"), Seg::Key(EVENT), Seg::Index(group)],
                0,
            )?
        } else {
            jsonc_edit::remove(
                &text,
                &[
                    Seg::Key("hooks"),
                    Seg::Key(EVENT),
                    Seg::Index(group),
                    Seg::Key("hooks"),
                    Seg::Index(handler),
                ],
                4,
            )?
        };
    }
}

/// Whether install owns `group` by value: it holds nothing but one handler. A group with
/// other handlers or fields of its own (such as a `matcher` or a description), or with a
/// comment (checked by the caller, since a value has none), is the user's, and only the
/// Trellis handler in it is edited.
pub fn owned_group(group: &Value) -> bool {
    group.as_object().is_some_and(|fields| fields.len() == 1)
        && group["hooks"]
            .as_array()
            .is_some_and(|handlers| handlers.len() == 1)
}

/// Whether a group (as JSON) holds a handler carrying `marker`.
pub fn group_has_marker(group: &Value, marker: &str) -> bool {
    group
        .get("hooks")
        .and_then(Value::as_array)
        .is_some_and(|handlers| handlers.iter().any(|h| handler_has_marker(h, marker)))
}
