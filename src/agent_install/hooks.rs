//! Hooks `trellis install --hooks` writes, for Claude Code and Codex, whose hooks share one JSON
//! shape. The table is [`Hook`]: #1463's events hook on `UserPromptSubmit`, and #1375's grade
//! hook on `UserPromptSubmit` (the turn's start) and `Stop` (the turn's grade), and for Claude
//! Code also on `SubagentStart` and `SubagentStop` (a subagent's own turn). Hook arrays
//! have no ID field, so a Trellis handler is the one whose command ends with its hook's
//! marker, a trailing shell comment such as `# trellis:events`, in its event's groups.
//! Install owns a group only when the group holds just its handler; in a group the user
//! shares, it edits only its handler.
use super::jsonc_edit::{self, Seg};
use serde::Serialize;
use serde_json::{Value, json};
use std::path::Path;

/// The events hook's marker.
pub const EVENTS_MARKER: &str = "# trellis:events";
/// The grade hook's marker, on all of its handlers.
pub const GRADE_MARKER: &str = "# trellis:grade";
/// A prompt handler's timeout in seconds, as the quickstart documents it: above the events
/// hook's 2 s bound and the grade hook's 2 s begin bound.
pub const TIMEOUT_SECS: u64 = 10;
/// The grade hook's stop handlers' timeout: its default wait plus 15 s (#1375 §3.5).
pub const GRADE_STOP_TIMEOUT_SECS: u64 = crate::daemon::hook_turn::DEFAULT_WAIT_SECS + 15;

/// A hook install can write.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Hook {
    /// #1463's events in the prompt.
    Events,
    /// #1375's turn grading.
    Grade,
}

impl Hook {
    pub const ALL: [Hook; 2] = [Hook::Events, Hook::Grade];

    pub fn as_str(self) -> &'static str {
        match self {
            Hook::Events => "events",
            Hook::Grade => "grade",
        }
    }

    pub fn parse(name: &str) -> Option<Hook> {
        Hook::ALL.into_iter().find(|hook| hook.as_str() == name)
    }

    /// The marker its handlers' commands end with.
    pub fn marker(self) -> &'static str {
        match self {
            Hook::Events => EVENTS_MARKER,
            Hook::Grade => GRADE_MARKER,
        }
    }

    /// The events of `client` it has a handler on, in the order install adds them. Only Claude
    /// Code's subagent hooks are documented to carry the `agent_id` that keys a subagent's
    /// turn (#1375 part 3), so Codex gets no subagent handlers.
    pub fn events(self, client: super::Client) -> &'static [&'static str] {
        match (self, client) {
            (Hook::Events, _) => &["UserPromptSubmit"],
            (Hook::Grade, super::Client::Claude) => {
                &["UserPromptSubmit", "Stop", "SubagentStart", "SubagentStop"]
            }
            (Hook::Grade, _) => &["UserPromptSubmit", "Stop"],
        }
    }

    /// The handler's timeout on `event`, in seconds.
    pub fn timeout_secs(self, event: &str) -> u64 {
        match (self, event) {
            (Hook::Grade, "Stop" | "SubagentStop") => GRADE_STOP_TIMEOUT_SECS,
            _ => TIMEOUT_SECS,
        }
    }

    /// The hook whose marker ends `command`, if any.
    pub fn of_command(command: &str) -> Option<Hook> {
        Hook::ALL
            .into_iter()
            .find(|hook| command.trim_end().ends_with(hook.marker()))
    }
}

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

/// The grade hook's command, the same on all of its events: `hook grade` branches on the
/// input's `hook_event_name`. The input's `cwd` names the checkout; `--workspace` is the
/// fallback for input without one (#1375 Q7). `--fail-on new` is part of the text, so doctor
/// sees the mode as part of the hook's state.
pub fn grade_command(
    trellis: &Path,
    client: super::Client,
    workspace: Workspace,
    fail_on_new: bool,
) -> String {
    let mut command = format!(
        "{} hook grade --client {}",
        shell_quote(&trellis.to_string_lossy()),
        client.as_str()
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
    if fail_on_new {
        command.push_str(FAIL_ON_NEW);
    }
    command.push_str(" 2>/dev/null || true ");
    command.push_str(GRADE_MARKER);
    command
}

/// How a grade command spells `--fail-on new`.
pub const FAIL_ON_NEW: &str = " --fail-on new";

/// The words of `command`'s first simple command as `sh` would split them, up to its first
/// unquoted operator (`|`, `&`, `;`, `#` at a word's start, a newline), without redirections:
/// spaces and tabs (the default IFS) separate words; single quotes, double quotes and backslashes quote. An unquoted
/// `<` or `>` ends the word before it, as in `sh`; a run of unquoted digits right before it is
/// the descriptor it redirects, not a word; the operator (`>`, `>>`, `>&`, `>|`, `<`, `<<`,
/// `<<-`, `<&`, `<>`) and the word after it, its target, are not words either. Nothing is
/// expanded or run. `None` when a quote is left open.
pub fn shell_words(command: &str) -> Option<Vec<String>> {
    /// The current word, whether it has begun (an empty quoted word counts), whether any of it
    /// was quoted, and whether it is a redirection's target.
    #[derive(Default)]
    struct Word {
        text: String,
        started: bool,
        quoted: bool,
        target: bool,
    }
    impl Word {
        fn end(&mut self, words: &mut Vec<String>) {
            if self.started {
                if self.target {
                    self.target = false;
                } else {
                    words.push(std::mem::take(&mut self.text));
                }
            }
            self.text.clear();
            (self.started, self.quoted) = (false, false);
        }
    }
    let mut words = Vec::new();
    let mut word = Word::default();
    let mut chars = command.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                (word.started, word.quoted) = (true, true);
                loop {
                    match chars.next()? {
                        '\'' => break,
                        other => word.text.push(other),
                    }
                }
            }
            '"' => {
                (word.started, word.quoted) = (true, true);
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' => match chars.next()? {
                            escaped @ ('"' | '\\' | '$' | '`') => word.text.push(escaped),
                            '\n' => {}
                            other => {
                                word.text.push('\\');
                                word.text.push(other);
                            }
                        },
                        other => word.text.push(other),
                    }
                }
            }
            '\\' => match chars.next() {
                Some('\n') | None => {}
                Some(other) => {
                    (word.started, word.quoted) = (true, true);
                    word.text.push(other);
                }
            },
            '|' | '&' | ';' | '\n' => break,
            '#' if !word.started => break,
            '<' | '>' => {
                let descriptor = word.started
                    && !word.quoted
                    && !word.target
                    && word.text.chars().all(|digit| digit.is_ascii_digit());
                if descriptor {
                    word.text.clear();
                    word.started = false;
                } else {
                    word.end(&mut words);
                }
                match (c, chars.peek()) {
                    ('>', Some('>' | '&' | '|')) | ('<', Some('&' | '>')) => {
                        chars.next();
                    }
                    ('<', Some('<')) => {
                        chars.next();
                        if chars.peek() == Some(&'-') {
                            chars.next();
                        }
                    }
                    _ => {}
                }
                word.target = true;
            }
            // Only the default IFS separates words (newline ends the command above): a
            // non-ASCII space such as U+00A0 is part of a word, as in `sh`.
            ' ' | '\t' => word.end(&mut words),
            other => {
                word.started = true;
                word.text.push(other);
            }
        }
    }
    word.end(&mut words);
    Some(words)
}

/// A grade handler's mode, read from its command's words as `hook grade` would parse them:
/// `Some(true)` for `--fail-on new` or `--fail-on=new`, `Some(false)` for any other or no
/// `--fail-on`, and `None` when the command can't be split.
pub fn fails_on_new(handler: &Value) -> Option<bool> {
    let words = shell_words(handler.get("command")?.as_str()?)?;
    let mut mode = None;
    let mut words = words.iter();
    while let Some(word) = words.next() {
        if word == "--fail-on" {
            mode = words.next().cloned();
        } else if let Some(value) = word.strip_prefix("--fail-on=") {
            mode = Some(value.to_owned());
        }
    }
    Some(mode.as_deref() == Some("new"))
}

/// The hook handler install writes, with its timeout in seconds.
pub fn handler(command: &str, timeout_secs: u64) -> Value {
    json!({"type": "command", "command": command, "timeout": timeout_secs})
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

fn groups(value: &Value, event: &str) -> Vec<Value> {
    value
        .get("hooks")
        .and_then(|hooks| hooks.get(event))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// The handler carrying `marker` in `event`'s groups of a JSON settings value, if any.
pub fn json_hook(value: &Value, event: &str, marker: &str) -> Option<Value> {
    let groups = groups(value, event);
    let (group, handler) = find(&groups, marker)?;
    Some(groups[group]["hooks"][handler].clone())
}

/// `text` (JSONC settings) with the handler carrying `marker` in `event`'s groups set to
/// `hook`, or added in a group of its own.
pub fn set_json(text: &str, event: &str, marker: &str, hook: &Value) -> Result<String, String> {
    let current = jsonc_edit::value(text)?;
    let groups = groups(&current, event);
    match find(&groups, marker) {
        Some((group, handler)) => {
            if groups[group]["hooks"][handler] == *hook {
                return Ok(text.to_owned());
            }
            jsonc_edit::replace(
                text,
                &[
                    Seg::Key("hooks"),
                    Seg::Key(event),
                    Seg::Index(group),
                    Seg::Key("hooks"),
                    Seg::Index(handler),
                ],
                hook.clone(),
            )
        }
        None => jsonc_edit::append(
            text,
            &[Seg::Key("hooks"), Seg::Key(event)],
            json!({"hooks": [hook]}),
        ),
    }
}

/// `text` (JSONC settings) without the handlers carrying `marker` in `event`'s groups. A
/// group left with no hook goes, then the event's array and `hooks` when they are left empty.
pub fn remove_json(text: &str, event: &str, marker: &str) -> Result<String, String> {
    let mut text = text.to_owned();
    loop {
        let groups = groups(&jsonc_edit::value(&text)?, event);
        let Some((group, handler)) = find(&groups, marker) else {
            return Ok(text);
        };
        // A comment in the group makes it the user's, whatever its value.
        let commented = jsonc_edit::has_comments_at(
            &text,
            &[Seg::Key("hooks"), Seg::Key(event), Seg::Index(group)],
        );
        let only = owned_group(&groups[group]) && !commented;
        text = if only {
            jsonc_edit::remove(
                &text,
                &[Seg::Key("hooks"), Seg::Key(event), Seg::Index(group)],
                0,
            )?
        } else {
            jsonc_edit::remove(
                &text,
                &[
                    Seg::Key("hooks"),
                    Seg::Key(event),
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
