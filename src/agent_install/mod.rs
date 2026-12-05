//! `trellis install`, `trellis uninstall` and `trellis doctor` (#1378): set up coding agents to
//! use Trellis. For each chosen client this registers the MCP server in the client's own
//! config format, writes a managed usage block into its instruction file and, with
//! `--hooks`, installs #1463's events hook and #1375's grade hook (Claude Code and Codex
//! only).
//!
//! The planner is a pure function of the environment value [`Env`], the [`Request`] and the
//! files it reads: every client path is derived from [`Env`], never from a home lookup here.
//! It reads each target once, bounded, computes the new bytes and fails as a whole when any
//! file fails to plan, so nothing is written. [`files::apply`] then writes each change
//! atomically. Install writes only the client files listed for the chosen clients and scope:
//! never Trellis state, and it never executes a command read from a config file. The one
//! command it may run is the installed `claude` CLI, for Claude Code's user scope.
pub mod block;
pub mod diff;
pub mod doctor;
pub mod files;
pub mod hooks;
pub mod jsonc_edit;
#[cfg(test)]
mod plan_tests;
#[cfg(test)]
mod tests;
pub mod toml_ops;

use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const CONFIRMATION_REQUIRED: &str = "confirmation_required";
pub const INSTALL_DECLINED: &str = "install_declined";
pub const CONFIG_INVALID: &str = "config_invalid";
pub const AGENTS_REQUIRED: &str = "agents_required";
pub const NO_AGENTS_DETECTED: &str = "no_agents_detected";
pub const SCOPE_UNSUPPORTED: &str = "scope_unsupported";
pub const CLIENT_COMMAND_FAILED: &str = "client_command_failed";

/// Codex stops reading `AGENTS.md` at this many bytes (`project_doc_max_bytes`).
pub const CODEX_DOC_MAX_BYTES: usize = 32 * 1024;
/// The largest `~/.claude.json` read to see Claude Code's user-scope entry. It is Claude's own
/// state file, only read, never written.
const CLAUDE_STATE_MAX_BYTES: u64 = 16 << 20;

/// A coding agent client.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Client {
    Claude,
    Codex,
    Cursor,
    Copilot,
    Opencode,
}

impl Client {
    pub const ALL: [Client; 5] = [
        Client::Claude,
        Client::Codex,
        Client::Cursor,
        Client::Copilot,
        Client::Opencode,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Client::Claude => "claude",
            Client::Codex => "codex",
            Client::Cursor => "cursor",
            Client::Copilot => "copilot",
            Client::Opencode => "opencode",
        }
    }

    pub fn parse(name: &str) -> Option<Client> {
        Client::ALL
            .into_iter()
            .find(|client| client.as_str() == name)
    }

    pub fn display(self) -> &'static str {
        match self {
            Client::Claude => "Claude Code",
            Client::Codex => "Codex",
            Client::Cursor => "Cursor",
            Client::Copilot => "Copilot (VS Code)",
            Client::Opencode => "OpenCode",
        }
    }

    /// Why the client has no user scope in v1, if it has none.
    pub fn no_global(self) -> Option<&'static str> {
        match self {
            Client::Cursor => Some(
                "Cursor's user mcp.json has no workspace variable (${workspaceFolder} there is the home folder) and its user rules live only in its settings",
            ),
            Client::Copilot => Some(
                "Copilot's user mcp-config.json has no workspace variable to name the checkout",
            ),
            _ => None,
        }
    }

    /// Whether `--hooks` installs a hook for the client in v1.
    pub fn has_hooks(self) -> bool {
        matches!(self, Client::Claude | Client::Codex)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    Project,
    Global,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Install,
    Uninstall,
}

/// The environment the planner resolves every client path through.
#[derive(Clone, Debug)]
pub struct Env {
    pub home: PathBuf,
    /// `CODEX_HOME`, or `~/.codex`.
    pub codex_home: PathBuf,
    /// `XDG_CONFIG_HOME`, or `~/.config`.
    pub xdg_config_home: PathBuf,
    /// The `PATH` entries, in order.
    pub path: Vec<PathBuf>,
}

impl Env {
    /// The process environment. `HOME` must be an absolute path.
    pub fn from_process() -> Result<Env, String> {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|home| home.is_absolute())
            .ok_or("invalid_request: HOME is not set to an absolute path")?;
        let absolute = |name: &str| {
            std::env::var_os(name)
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
        };
        Ok(Env {
            codex_home: absolute("CODEX_HOME").unwrap_or_else(|| home.join(".codex")),
            xdg_config_home: absolute("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config")),
            path: std::env::var_os("PATH")
                .map(|path| std::env::split_paths(&path).collect())
                .unwrap_or_default(),
            home,
        })
    }

    /// The first executable `name` on `PATH` (absolute entries only).
    pub fn which(&self, name: &str) -> Option<PathBuf> {
        use std::os::unix::fs::PermissionsExt;
        self.path
            .iter()
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join(name))
            .find(|candidate| {
                std::fs::metadata(candidate)
                    .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
            })
    }
}

/// What to plan.
#[derive(Clone, Debug)]
pub struct Request {
    pub action: Action,
    pub scope: Scope,
    pub clients: Vec<Client>,
    /// The hooks to install where the client has hooks. Uninstall always removes them all.
    pub hooks: Vec<hooks::Hook>,
    /// Whether the grade hook blocks a stop on a new deviation (`--fail-on new`); `None`
    /// keeps the mode the installed grade hook has, and is report mode when there is none.
    pub fail_on_new: Option<bool>,
    /// The checkout (resolved). Required in project scope.
    pub checkout: Option<PathBuf>,
    /// The `trellis` executable to register (absolute).
    pub trellis: PathBuf,
}

/// What an item is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ItemKind {
    Mcp,
    Instructions,
    Hook,
}

/// An item's state before the plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ItemState {
    Absent,
    Current,
    /// Present, but not what install would write.
    Different,
    /// Not readable here (Claude Code's user scope when `~/.claude.json` can't be read).
    Unknown,
}

/// One Trellis entry the plan considered.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub client: Client,
    pub kind: ItemKind,
    pub path: PathBuf,
    pub state: ItemState,
    /// The executable the entry registers, when it has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// A hook handler's hook.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hook: Option<hooks::Hook>,
    /// A hook handler's client event.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event: Option<&'static str>,
    /// An installed grade handler's own mode, `new` or `none`; absent when there is no
    /// installed handler or its command can't be split into words.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fail_on: Option<&'static str>,
}

/// A client CLI command the plan runs (only `claude mcp`, for Claude Code's user scope).
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientCommand {
    pub argv: Vec<String>,
    /// The installed client CLI that runs it; `None` when it isn't installed, so the command
    /// is printed for the user instead.
    pub program: Option<PathBuf>,
}

impl ClientCommand {
    pub fn display(&self) -> String {
        self.argv
            .iter()
            .map(|arg| hooks::shell_quote(arg))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// A file the plan could not plan, with its typed reason.
#[derive(Clone, Debug, Serialize)]
pub struct FileError {
    pub path: PathBuf,
    pub error: String,
}

/// A complete plan.
#[derive(Clone, Debug, Default)]
pub struct Plan {
    pub changes: Vec<files::Change>,
    /// Which planned files Git tracks in the checkout.
    pub tracked: Vec<PathBuf>,
    pub commands: Vec<ClientCommand>,
    pub items: Vec<Item>,
    pub errors: Vec<FileError>,
    pub warnings: Vec<String>,
    pub next_steps: Vec<String>,
    /// Config files that make a client use another Trellis entry than the one planned.
    pub shadowed: Vec<(Client, PathBuf)>,
}

impl Plan {
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty() && self.commands.is_empty()
    }
}

/// One edit to a file, applied in the plan's direction.
#[derive(Clone, Debug)]
enum Edit {
    /// The MCP entry `trellis` in the JSON object at `container`.
    JsonServer {
        container: Vec<&'static str>,
        value: Value,
    },
    /// A `trellis` entry in the JSON object at `container` that no client should keep (VS
    /// Code's legacy `.vscode/mcp.json`): both directions remove it.
    RemoveJsonServer { container: Vec<&'static str> },
    /// Codex's `[mcp_servers.trellis]`.
    TomlServer { command: String, args: Vec<String> },
    /// The `tools` block.
    Block { content: String },
    /// A hook's handler on `event` in a JSON settings or `hooks.json` file. `retained` is the
    /// grade handler in `--fail-on new` mode when the request leaves the mode to the file:
    /// [`Edit::resolved`] then picks `hook` or `retained` from the file's snapshot.
    JsonHook {
        kind: hooks::Hook,
        event: &'static str,
        hook: Value,
        retained: Option<Value>,
    },
    /// A hook's handler on `event` in TOML `[[hooks.<event>]]`, as [`Edit::JsonHook`].
    TomlHook {
        kind: hooks::Hook,
        event: &'static str,
        hook: Value,
        retained: Option<Value>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Format {
    Json,
    Toml,
    Markdown,
}

impl Edit {
    fn format(&self) -> Format {
        match self {
            Edit::JsonServer { .. } | Edit::RemoveJsonServer { .. } | Edit::JsonHook { .. } => {
                Format::Json
            }
            Edit::TomlServer { .. } | Edit::TomlHook { .. } => Format::Toml,
            Edit::Block { .. } => Format::Markdown,
        }
    }

    /// The entry's state in `text` and the executable it registers.
    fn state(&self, text: &str) -> Result<(ItemState, Option<String>), String> {
        let compare = |found: Option<Value>, desired: &Value| match found {
            None => ItemState::Absent,
            Some(found) if &found == desired => ItemState::Current,
            Some(_) => ItemState::Different,
        };
        Ok(match self {
            Edit::JsonServer { container, value } => {
                let found = json_text_value(text)?
                    .pointer(&pointer(container, "trellis"))
                    .cloned();
                let command = found.as_ref().and_then(registered_command);
                (compare(found, value), command)
            }
            Edit::RemoveJsonServer { container } => {
                let found = json_text_value(text)?
                    .pointer(&pointer(container, "trellis"))
                    .cloned();
                let command = found.as_ref().and_then(registered_command);
                let state = if found.is_some() {
                    ItemState::Different
                } else {
                    ItemState::Absent
                };
                (state, command)
            }
            Edit::TomlServer { command, args } => {
                let found = toml_ops::server(text)?;
                let registered = found.as_ref().and_then(registered_command);
                (
                    compare(found, &toml_ops::server_value(command, args)),
                    registered,
                )
            }
            Edit::Block { content } => match block::find(text, block::TOOLS)? {
                None => (ItemState::Absent, None),
                Some(found) => {
                    let nl = block::line_ending(text);
                    let rendered = block::render(block::TOOLS, content, nl);
                    let present = &text[found.start..found.end];
                    let same = present == rendered
                        || (found.end == text.len() && rendered.strip_suffix(nl) == Some(present));
                    let state = if same {
                        ItemState::Current
                    } else {
                        ItemState::Different
                    };
                    (state, None)
                }
            },
            Edit::JsonHook {
                kind, event, hook, ..
            } => {
                let found = hooks::json_hook(&json_text_value(text)?, event, kind.marker());
                (compare(found, hook), None)
            }
            Edit::TomlHook {
                kind, event, hook, ..
            } => {
                let found = toml_ops::find_hook(text, event, kind.marker())?
                    .map(|(_, handler, group)| group["hooks"][handler].clone());
                (compare(found, hook), None)
            }
        })
    }

    /// A hook handler's hook and event.
    fn hook(&self) -> Option<(hooks::Hook, &'static str)> {
        match self {
            Edit::JsonHook { kind, event, .. } | Edit::TomlHook { kind, event, .. } => {
                Some((*kind, event))
            }
            _ => None,
        }
    }

    /// The edit with a grade mode left to the file settled: `--fail-on new` when `blocking`,
    /// the mode the file's snapshot has.
    fn resolved(&self, blocking: bool) -> Edit {
        match self {
            Edit::JsonHook {
                kind,
                event,
                retained: Some(retained),
                ..
            } if blocking => Edit::JsonHook {
                kind: *kind,
                event,
                hook: retained.clone(),
                retained: None,
            },
            Edit::TomlHook {
                kind,
                event,
                retained: Some(retained),
                ..
            } if blocking => Edit::TomlHook {
                kind: *kind,
                event,
                hook: retained.clone(),
                retained: None,
            },
            edit => edit.clone(),
        }
    }

    fn install(&self, text: &str) -> Result<String, String> {
        match self {
            Edit::JsonServer { container, value } => {
                let base = json_base(text);
                let mut path: Vec<jsonc_edit::Seg> = container
                    .iter()
                    .map(|key| jsonc_edit::Seg::Key(key))
                    .collect();
                path.push(jsonc_edit::Seg::Key("trellis"));
                if json_text_value(text)?.pointer(&pointer(container, "trellis")) == Some(value) {
                    return Ok(text.to_owned());
                }
                jsonc_edit::set(&base, &path, value.clone())
            }
            Edit::RemoveJsonServer { container } => remove_json_server(text, container),
            Edit::TomlServer { command, args } => toml_ops::set_server(text, command, args),
            Edit::Block { content } => block::upsert(text, block::TOOLS, content),
            Edit::JsonHook {
                kind, event, hook, ..
            } => hooks::set_json(&json_base(text), event, kind.marker(), hook),
            Edit::TomlHook {
                kind, event, hook, ..
            } => toml_ops::set_hook(text, event, kind.marker(), hook),
        }
    }

    fn uninstall(&self, text: &str) -> Result<String, String> {
        match self {
            Edit::JsonServer { container, .. } | Edit::RemoveJsonServer { container } => {
                remove_json_server(text, container)
            }
            Edit::TomlServer { .. } => toml_ops::remove_server(text),
            Edit::Block { .. } => block::remove(text, block::TOOLS),
            Edit::JsonHook { kind, event, .. } => {
                if hooks::json_hook(&json_text_value(text)?, event, kind.marker()).is_none() {
                    return Ok(text.to_owned());
                }
                hooks::remove_json(text, event, kind.marker())
            }
            Edit::TomlHook { kind, event, .. } => toml_ops::remove_hook(text, event, kind.marker()),
        }
    }
}

/// `text` without the `trellis` entry in the object at `container`, pruning containers left
/// empty.
fn remove_json_server(text: &str, container: &[&'static str]) -> Result<String, String> {
    if json_text_value(text)?
        .pointer(&pointer(container, "trellis"))
        .is_none()
    {
        return Ok(text.to_owned());
    }
    let mut path: Vec<jsonc_edit::Seg> = container
        .iter()
        .map(|key| jsonc_edit::Seg::Key(key))
        .collect();
    path.push(jsonc_edit::Seg::Key("trellis"));
    jsonc_edit::remove(text, &path, 0)
}

/// A JSON Pointer to `key` in the object at `container`.
fn pointer(container: &[&str], key: &str) -> String {
    container
        .iter()
        .chain(std::iter::once(&key))
        .map(|part| format!("/{}", part.replace('~', "~0").replace('/', "~1")))
        .collect()
}

/// Whether `text` holds no JSON at all (empty, whitespace or a byte order mark only); such a
/// file is planned as `{}`.
fn json_blank(text: &str) -> bool {
    text.trim_start_matches('\u{feff}').trim().is_empty()
}

fn json_base(text: &str) -> String {
    if json_blank(text) {
        "{}\n".to_owned()
    } else {
        text.to_owned()
    }
}

fn json_text_value(text: &str) -> Result<Value, String> {
    if json_blank(text) {
        return Ok(json!({}));
    }
    jsonc_edit::value(text)
}

/// The executable an MCP entry registers: `command` as a string, or OpenCode's `command[0]`.
fn registered_command(entry: &Value) -> Option<String> {
    match entry.get("command")? {
        Value::String(command) => Some(command.clone()),
        Value::Array(argv) => argv.first()?.as_str().map(str::to_owned),
        _ => None,
    }
}

/// Whether a file left by uninstall holds nothing and should be deleted.
fn empty_after_uninstall(format: Format, text: &str) -> bool {
    let bare = text.trim_start_matches('\u{feff}');
    match format {
        Format::Markdown | Format::Toml => bare.trim().is_empty(),
        Format::Json => {
            bare.trim().is_empty()
                || (!jsonc_edit::has_comments(bare)
                    && jsonc_edit::value(bare).is_ok_and(|value| value == json!({})))
        }
    }
}

/// One wanted entry: a client's edit of one file.
struct Want {
    client: Client,
    kind: ItemKind,
    path: PathBuf,
    edit: Edit,
}

/// The paths a scope's files live at.
struct Layout<'a> {
    env: &'a Env,
    scope: Scope,
    checkout: Option<&'a Path>,
}

impl Layout<'_> {
    fn project(&self, relative: &str) -> PathBuf {
        self.checkout.unwrap_or(Path::new("/")).join(relative)
    }

    fn opencode_dir(&self) -> PathBuf {
        self.env.xdg_config_home.join("opencode")
    }
}

fn read_text(path: &Path) -> Option<String> {
    let real = files::resolve(path).ok()?;
    let snapshot = files::read(&real).ok()??;
    String::from_utf8(snapshot.bytes).ok()
}

/// Claude Code's instruction files that count against its `AGENTS.md` fallback, in one
/// directory.
const CLAUDE_FILES: [&str; 3] = ["CLAUDE.md", ".claude/CLAUDE.md", "CLAUDE.local.md"];

/// The `@path` imports in a Claude instruction file's `text`. Claude Code skips fenced code
/// blocks and code spans; this follows CommonMark for both. A fence closes with a run of the
/// same character at least as long. A code span opens on a backtick run and closes on the
/// next run of exactly that length in the same paragraph, across line endings; a blank line
/// or a fence ends the paragraph, and a run left unclosed is literal text. Where it is unsure
/// it finds no import, which routes Claude to the owned rules file that always loads: it
/// joins Markdown blocks that aren't separated by a blank line (so a span may look longer, never
/// shorter), and it skips indented code.
fn claude_imports(text: &str) -> Vec<String> {
    let mut imports = Vec::new();
    let mut fence: Option<(char, usize)> = None;
    let mut paragraph: Vec<&str> = Vec::new();
    let flush = |paragraph: &mut Vec<&str>, imports: &mut Vec<String>| {
        if paragraph.is_empty() {
            return;
        }
        let outside = outside_code_spans(&paragraph.join("\n"));
        for token in outside.split_whitespace() {
            if let Some(path) = token.strip_prefix('@')
                && !path.is_empty()
            {
                imports.push(path.to_owned());
            }
        }
        paragraph.clear();
    };
    for line in text.lines() {
        let trimmed = line.trim_start_matches(' ');
        let indent = line.len() - trimmed.len();
        let run = |c: char| trimmed.chars().take_while(|x| *x == c).count();
        if let Some((c, n)) = fence {
            if indent <= 3 && run(c) >= n && trimmed[run(c)..].trim().is_empty() {
                fence = None;
            }
            continue;
        }
        if indent <= 3
            && let Some(c) = ['`', '~'].into_iter().find(|c| run(*c) >= 3)
        {
            flush(&mut paragraph, &mut imports);
            fence = Some((c, run(c)));
            continue;
        }
        if line.trim().is_empty() {
            flush(&mut paragraph, &mut imports);
            continue;
        }
        // Indented code can't start a paragraph; inside one, the line continues it.
        if paragraph.is_empty() && (indent >= 4 || line.starts_with('\t')) {
            continue;
        }
        paragraph.push(line);
    }
    flush(&mut paragraph, &mut imports);
    imports
}

/// `text` (one paragraph) with its code spans blanked. A backtick run opens a span closed by
/// the next run of exactly the same length; with none, the run is literal. A backtick after
/// an odd run of backslashes is escaped and opens nothing; backslash escapes don't apply
/// inside a span.
fn outside_code_spans(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while at < chars.len() {
        // Outside a span, a backslash escapes the next character, so a backtick is escaped
        // only after an odd run of backslashes (`\\` is an escaped backslash). Inside a span
        // backslashes are literal; the search below skips spans whole, so it never sees them.
        if chars[at] == '\\' {
            let run = chars[at..].iter().take_while(|c| **c == '\\').count();
            out.extend(std::iter::repeat_n('\\', run));
            at += run;
            if run % 2 == 1 && chars.get(at) == Some(&'`') {
                out.push('`');
                at += 1;
            }
            continue;
        }
        if chars[at] != '`' {
            out.push(chars[at]);
            at += 1;
            continue;
        }
        let length = chars[at..].iter().take_while(|c| **c == '`').count();
        let mut search = at + length;
        let mut close = None;
        while search < chars.len() {
            if chars[search] == '`' {
                let other = chars[search..].iter().take_while(|c| **c == '`').count();
                if other == length {
                    close = Some(search + other);
                    break;
                }
                search += other;
            } else {
                search += 1;
            }
        }
        match close {
            Some(end) => {
                out.push(' ');
                at = end;
            }
            None => {
                out.extend(std::iter::repeat_n('`', length));
                at += length;
            }
        }
    }
    out
}

/// Whether the Claude instruction file `file` reaches the checkout's `AGENTS.md`: it is a
/// link to it, or imports it directly.
fn claude_file_reaches_agents_md(file: &Path, agents: Option<&PathBuf>, home: &Path) -> bool {
    let Some(agents) = agents else {
        return false;
    };
    if files::resolve(file).ok().as_ref() == Some(agents) {
        return true;
    }
    let Some(text) = read_text(file) else {
        return false;
    };
    let dir = file.parent().unwrap_or(Path::new("/"));
    claude_imports(&text).iter().any(|import| {
        let trimmed = import.trim_end_matches([',', ';', ':', ')', '.']);
        [import.as_str(), trimmed].iter().any(|candidate| {
            let path = match candidate.strip_prefix("~/") {
                Some(rest) => home.join(rest),
                None => dir.join(candidate),
            };
            files::resolve(&path).ok().as_ref() == Some(agents)
        })
    })
}

/// Whether Claude Code reads the checkout's `AGENTS.md`, as far as the files show. It does
/// when none of `CLAUDE.md`, `.claude/CLAUDE.md` or `CLAUDE.local.md` is in the checkout or
/// any directory above it (the user's `~/.claude/CLAUDE.md` doesn't count), or when one of
/// the checkout's links to `AGENTS.md` or imports it. Anything else routes Claude to the owned
/// `.claude/rules/trellis.md`, which always loads. Direct `AGENTS.md` reading also needs
/// Claude Code v2.1.277 or later and the default instruction setting, which no file shows;
/// doctor reports that.
pub fn claude_reads_agents_md(checkout: &Path, home: &Path) -> bool {
    claude_route_blocker(checkout, home).is_none()
}

/// Whether one of the checkout's Claude files links to or imports `AGENTS.md`, so Claude
/// reads it through that file whatever its version or settings.
pub fn claude_imports_agents_md(checkout: &Path, home: &Path) -> bool {
    let agents = files::resolve(&checkout.join("AGENTS.md")).ok();
    CLAUDE_FILES
        .iter()
        .map(|name| checkout.join(name))
        .filter(|path| std::fs::symlink_metadata(path).is_ok())
        .any(|file| claude_file_reaches_agents_md(&file, agents.as_ref(), home))
}

/// The file that makes Claude Code skip the checkout's `AGENTS.md`, if any.
pub fn claude_route_blocker(checkout: &Path, home: &Path) -> Option<PathBuf> {
    let exists = |path: &Path| std::fs::symlink_metadata(path).is_ok();
    let agents = files::resolve(&checkout.join("AGENTS.md")).ok();
    let own: Vec<PathBuf> = CLAUDE_FILES
        .iter()
        .map(|name| checkout.join(name))
        .filter(|path| exists(path))
        .collect();
    if own
        .iter()
        .any(|file| claude_file_reaches_agents_md(file, agents.as_ref(), home))
    {
        return None;
    }
    if let Some(first) = own.into_iter().next() {
        return Some(first);
    }
    checkout.ancestors().skip(1).find_map(|dir| {
        CLAUDE_FILES
            .iter()
            .map(|name| dir.join(name))
            .filter(|path| *path != home.join(".claude/CLAUDE.md"))
            .find(|path| exists(path))
    })
}

/// The MCP server arguments: project scope names the checkout.
fn mcp_args(checkout: Option<&Path>) -> Vec<String> {
    let mut args = vec!["mcp".to_owned()];
    if let Some(checkout) = checkout {
        args.push("--workspace".into());
        args.push(checkout.to_string_lossy().into_owned());
    }
    args
}

/// The entries a client gets in a scope.
fn wants(client: Client, layout: &Layout, request: &Request, plan: &mut Plan) -> Vec<Want> {
    let trellis = request.trellis.to_string_lossy().into_owned();
    let project = layout.scope == Scope::Project;
    let workspace = if project { layout.checkout } else { None };
    let args = mcp_args(workspace);
    let stdio = json!({"type": "stdio", "command": trellis, "args": args});
    let content = block::tools_content(!project);
    let block = Edit::Block {
        content: content.clone(),
    };
    let want = |kind, path: PathBuf, edit| Want {
        client,
        kind,
        path,
        edit,
    };
    let mut out = Vec::new();
    // Uninstall removes every hook, whatever it was asked.
    let hook_list: Vec<hooks::Hook> = match request.action {
        Action::Install => request.hooks.clone(),
        Action::Uninstall => hooks::Hook::ALL.to_vec(),
    };
    match (client, layout.scope) {
        (Client::Claude, Scope::Project) => {
            let checkout = layout.checkout.unwrap_or(Path::new("/"));
            out.push(want(
                ItemKind::Mcp,
                layout.project(".mcp.json"),
                Edit::JsonServer {
                    container: vec!["mcpServers"],
                    value: stdio.clone(),
                },
            ));
            let blocker = claude_route_blocker(checkout, &layout.env.home);
            let rules = layout.project(".claude/rules/trellis.md");
            let agents = layout.project("AGENTS.md");
            match (&blocker, request.action) {
                // Uninstall looks at both routes: the one install took may differ from today's.
                (_, Action::Uninstall) => {
                    out.push(want(ItemKind::Instructions, agents, block.clone()));
                    out.push(want(ItemKind::Instructions, rules, block.clone()));
                }
                (None, Action::Install) => {
                    if !claude_imports_agents_md(checkout, &layout.env.home) {
                        plan.warnings.push(
                            "Claude Code reads AGENTS.md directly only from v2.1.277 with its default instruction setting; on older versions import it from a CLAUDE.md".into(),
                        );
                    }
                    out.push(want(ItemKind::Instructions, agents, block.clone()));
                }
                (Some(file), Action::Install) => {
                    plan.warnings.push(format!(
                        "Claude Code: {} makes Claude skip AGENTS.md, so its instructions go in .claude/rules/trellis.md",
                        file.display()
                    ));
                    out.push(want(ItemKind::Instructions, rules, block.clone()));
                }
            }
            let settings = layout.project(".claude/settings.local.json");
            for edit in
                hook_edits(
                    client,
                    &hook_list,
                    false,
                    request,
                    &|hook, fail_on_new| match hook {
                        hooks::Hook::Events => hooks::events_command(
                            &request.trellis,
                            hooks::Workspace::Path(checkout),
                        ),
                        hooks::Hook::Grade => hooks::grade_command(
                            &request.trellis,
                            client,
                            hooks::Workspace::Path(checkout),
                            fail_on_new,
                        ),
                    },
                )
            {
                out.push(want(ItemKind::Hook, settings.clone(), edit));
            }
        }
        (Client::Claude, Scope::Global) => {
            out.push(want(
                ItemKind::Instructions,
                layout.env.home.join(".claude/rules/trellis.md"),
                block.clone(),
            ));
            let settings = layout.env.home.join(".claude/settings.json");
            let workspace = || hooks::Workspace::Expression("\"$CLAUDE_PROJECT_DIR\"");
            for edit in
                hook_edits(
                    client,
                    &hook_list,
                    false,
                    request,
                    &|hook, fail_on_new| match hook {
                        hooks::Hook::Events => hooks::events_command(&request.trellis, workspace()),
                        hooks::Hook::Grade => {
                            hooks::grade_command(&request.trellis, client, workspace(), fail_on_new)
                        }
                    },
                )
            {
                out.push(want(ItemKind::Hook, settings.clone(), edit));
            }
        }
        (Client::Codex, scope) => {
            let dir = match scope {
                Scope::Project => layout.project(".codex"),
                Scope::Global => layout.env.codex_home.clone(),
            };
            let config = dir.join("config.toml");
            out.push(want(
                ItemKind::Mcp,
                config.clone(),
                Edit::TomlServer {
                    command: trellis.clone(),
                    args: args.clone(),
                },
            ));
            let agents = match scope {
                Scope::Project => layout.project("AGENTS.md"),
                Scope::Global => layout.env.codex_home.join("AGENTS.md"),
            };
            out.push(want(ItemKind::Instructions, agents, block.clone()));
            if !hook_list.is_empty() {
                let workspace = || match layout.checkout {
                    Some(checkout) if project => hooks::Workspace::Path(checkout),
                    _ => hooks::Workspace::Cwd,
                };
                let toml_layer = read_text(&config)
                    .and_then(|text| toml_ops::has_hooks(&text).ok())
                    .unwrap_or(false);
                let hooks_json = dir.join("hooks.json");
                let command = |hook, fail_on_new| match hook {
                    hooks::Hook::Events => hooks::events_command(&request.trellis, workspace()),
                    hooks::Hook::Grade => {
                        hooks::grade_command(&request.trellis, client, workspace(), fail_on_new)
                    }
                };
                // A layer that declares hooks in config.toml gets the hooks there, since Codex
                // warns when one layer mixes both formats. Uninstall looks in both.
                if toml_layer || request.action == Action::Uninstall {
                    for edit in hook_edits(client, &hook_list, true, request, &command) {
                        out.push(want(ItemKind::Hook, config.clone(), edit));
                    }
                }
                if !toml_layer || request.action == Action::Uninstall {
                    for edit in hook_edits(client, &hook_list, false, request, &command) {
                        out.push(want(ItemKind::Hook, hooks_json.clone(), edit));
                    }
                }
            }
        }
        (Client::Cursor, Scope::Project) => {
            out.push(want(
                ItemKind::Mcp,
                layout.project(".cursor/mcp.json"),
                Edit::JsonServer {
                    container: vec!["mcpServers"],
                    value: stdio.clone(),
                },
            ));
            out.push(want(
                ItemKind::Instructions,
                layout.project("AGENTS.md"),
                block.clone(),
            ));
        }
        (Client::Copilot, Scope::Project) => {
            // Owner ruling B (2026-12-03): Copilot's harness reads the workspace-root
            // `.mcp.json`, the entry Claude Code uses; `.vscode/mcp.json` belongs to VS Code's
            // deprecated Local harness.
            out.push(want(
                ItemKind::Mcp,
                layout.project(".mcp.json"),
                Edit::JsonServer {
                    container: vec!["mcpServers"],
                    value: stdio.clone(),
                },
            ));
            // An entry an earlier install wrote there is migrated (install) or removed.
            out.push(want(
                ItemKind::Mcp,
                layout.project(".vscode/mcp.json"),
                Edit::RemoveJsonServer {
                    container: vec!["servers"],
                },
            ));
            out.push(want(
                ItemKind::Instructions,
                layout.project("AGENTS.md"),
                block.clone(),
            ));
        }
        (Client::Opencode, scope) => {
            let mut command = vec![trellis.clone()];
            command.extend(args.iter().cloned());
            let value = json!({"type": "local", "command": command});
            let edit = Edit::JsonServer {
                container: vec!["mcp", "servers"],
                value: value.clone(),
            };
            let candidates = opencode_files(layout);
            let existing: Vec<PathBuf> = candidates
                .iter()
                .filter(|path| std::fs::symlink_metadata(path).is_ok())
                .cloned()
                .collect();
            match request.action {
                // Uninstall removes the entry from every OpenCode file of the scope.
                Action::Uninstall => {
                    for path in &existing {
                        out.push(want(ItemKind::Mcp, path.clone(), edit.clone()));
                    }
                    if existing.is_empty() {
                        out.push(want(ItemKind::Mcp, candidates[0].clone(), edit.clone()));
                    }
                }
                Action::Install => {
                    // The file OpenCode merges last among the scope's own, so its entry wins.
                    let target = existing
                        .first()
                        .cloned()
                        .unwrap_or_else(|| candidates[candidates.len() - 1].clone());
                    opencode_precedence(layout, &target, &existing, &value, plan);
                    out.push(want(ItemKind::Mcp, target, edit));
                }
            }
            let agents = match scope {
                Scope::Project => layout.project("AGENTS.md"),
                Scope::Global => layout.opencode_dir().join("AGENTS.md"),
            };
            if scope == Scope::Global
                && request.action == Action::Install
                && std::fs::symlink_metadata(&agents).is_err()
                && std::fs::symlink_metadata(layout.env.home.join(".claude/CLAUDE.md")).is_ok()
            {
                plan.warnings.push(format!(
                    "OpenCode: creating {} switches off its fallback to ~/.claude/CLAUDE.md",
                    agents.display()
                ));
            }
            out.push(want(ItemKind::Instructions, agents, block));
        }
        (Client::Cursor | Client::Copilot, Scope::Global) => {}
    }
    out
}

/// The handlers of `hooks`, each hook's on every one of `client`'s events, in TOML or JSON, with
/// the command `command` gives each hook in a mode (`--fail-on new` or not). When the request leaves
/// the grade hook's mode to the file, its edits carry both modes, and the planner picks one from
/// the file's snapshot (see [`Edit::resolved`]).
fn hook_edits(
    client: Client,
    hooks: &[hooks::Hook],
    toml: bool,
    request: &Request,
    command: &dyn Fn(hooks::Hook, bool) -> String,
) -> Vec<Edit> {
    let mut out = Vec::new();
    for &kind in hooks {
        let mode = request.fail_on_new.unwrap_or(false);
        let text = command(kind, mode);
        let blocking = (kind == hooks::Hook::Grade && request.fail_on_new.is_none())
            .then(|| command(kind, true));
        for &event in kind.events(client) {
            let timeout = kind.timeout_secs(event);
            let hook = hooks::handler(&text, timeout);
            let retained = blocking
                .as_deref()
                .map(|blocking| hooks::handler(blocking, timeout));
            out.push(if toml {
                Edit::TomlHook {
                    kind,
                    event,
                    hook,
                    retained,
                }
            } else {
                Edit::JsonHook {
                    kind,
                    event,
                    hook,
                    retained,
                }
            });
        }
    }
    out
}

/// The installed handler of `kind` on `event` in a hook file's `text`, if any.
fn installed_handler(text: &str, format: Format, kind: hooks::Hook, event: &str) -> Option<Value> {
    match format {
        Format::Json => hooks::json_hook(&json_text_value(text).ok()?, event, kind.marker()),
        Format::Toml => toml_ops::find_hook(text, event, kind.marker())
            .ok()
            .flatten()
            .map(|(_, handler, group)| group["hooks"][handler].clone()),
        Format::Markdown => None,
    }
}

/// Whether `client`'s grade handlers in a hook file's `text` block on new deviations: any of
/// them whose command's words carry `--fail-on new`. Report mode when there are none, or when a
/// command can't be split.
fn grade_blocks(text: &str, format: Format, client: Client) -> bool {
    hooks::Hook::Grade.events(client).iter().any(|event| {
        installed_handler(text, format, hooks::Hook::Grade, event)
            .and_then(|handler| hooks::fails_on_new(&handler))
            .unwrap_or(false)
    })
}

/// A scope's OpenCode config files, the one OpenCode merges last (highest precedence) first:
/// `.opencode/` overrides the checkout's direct config. Which of `opencode.json` and
/// `opencode.jsonc` in one directory wins isn't documented; both are reported.
fn opencode_files(layout: &Layout) -> Vec<PathBuf> {
    match layout.scope {
        Scope::Project => vec![
            layout.project(".opencode/opencode.jsonc"),
            layout.project(".opencode/opencode.json"),
            layout.project("opencode.jsonc"),
            layout.project("opencode.json"),
        ],
        Scope::Global => vec![
            layout.opencode_dir().join("opencode.jsonc"),
            layout.opencode_dir().join("opencode.json"),
        ],
    }
}

/// OpenCode's `mcp.servers.trellis` in `path`, if the file has one.
fn opencode_entry(path: &Path) -> Option<Value> {
    let text = read_text(path)?;
    json_text_value(&text)
        .ok()?
        .pointer("/mcp/servers/trellis")
        .cloned()
}

/// Report what makes OpenCode use another `trellis` entry than the one install writes to
/// `target`: a config OpenCode merges after it (a `.opencode/` config above the checkout for
/// project scope; any project config for user scope) that registers a different entry, and a
/// same-directory `opencode.json`/`opencode.jsonc` pair, whose order isn't documented.
/// Lower-precedence duplicates in the scope are reported too; uninstall removes them.
fn opencode_precedence(
    layout: &Layout,
    target: &Path,
    existing: &[PathBuf],
    desired: &Value,
    plan: &mut Plan,
) {
    for path in existing.iter().filter(|path| path.as_path() != target) {
        let same_dir = path.parent() == target.parent();
        if same_dir {
            plan.warnings.push(format!(
                "OpenCode: both {} and {} exist; which one OpenCode prefers isn't documented, so install writes to {}",
                target.display(),
                path.display(),
                target.display()
            ));
        }
        if opencode_entry(path).is_some() {
            plan.warnings.push(format!(
                "OpenCode: {} also registers trellis; uninstall removes it",
                path.display()
            ));
            if same_dir {
                plan.shadowed.push((Client::Opencode, path.clone()));
            }
        }
    }
    let mut above: Vec<PathBuf> = Vec::new();
    match (layout.scope, layout.checkout) {
        (Scope::Project, Some(checkout)) => {
            if !target.starts_with(checkout.join(".opencode")) {
                for dir in checkout.ancestors().skip(1) {
                    above.push(dir.join(".opencode/opencode.jsonc"));
                    above.push(dir.join(".opencode/opencode.json"));
                }
            }
        }
        (Scope::Global, Some(checkout)) => {
            for dir in checkout.ancestors() {
                for name in [
                    ".opencode/opencode.jsonc",
                    ".opencode/opencode.json",
                    "opencode.jsonc",
                    "opencode.json",
                ] {
                    above.push(dir.join(name));
                }
            }
        }
        _ => {}
    }
    for path in above {
        if let Some(entry) = opencode_entry(&path)
            && &entry != desired
        {
            plan.warnings.push(format!(
                "OpenCode: {} registers a different trellis server and takes precedence over {}, so OpenCode uses that one",
                path.display(),
                target.display()
            ));
            plan.shadowed.push((Client::Opencode, path));
        }
    }
}

/// Claude Code's user-scope MCP entry, as `~/.claude.json` holds it (top-level `mcpServers`;
/// read only, never written).
fn claude_user_entry(env: &Env) -> Result<Option<Value>, ()> {
    let path = env.home.join(".claude.json");
    let meta = match std::fs::metadata(&path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(()),
    };
    if !meta.is_file() || meta.len() > CLAUDE_STATE_MAX_BYTES {
        return Err(());
    }
    let bytes = std::fs::read(&path).map_err(|_| ())?;
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| ())?;
    Ok(value.pointer("/mcpServers/trellis").cloned())
}

/// Claude Code's user scope: the MCP entry goes through `claude mcp`, never by editing
/// `~/.claude.json`, which Claude rewrites while it runs.
fn claude_user_mcp(env: &Env, request: &Request, plan: &mut Plan) {
    let trellis = request.trellis.to_string_lossy().into_owned();
    let desired = json!({"type": "stdio", "command": trellis, "args": ["mcp"]});
    let found = claude_user_entry(env);
    // Claude may add fields of its own, so only the command and arguments are compared.
    let matches = |entry: &Value| {
        entry.get("command") == desired.get("command") && entry.get("args") == desired.get("args")
    };
    let state = match &found {
        Ok(None) => ItemState::Absent,
        Ok(Some(entry)) if matches(entry) => ItemState::Current,
        Ok(Some(_)) => ItemState::Different,
        Err(()) => ItemState::Unknown,
    };
    plan.items.push(Item {
        client: Client::Claude,
        kind: ItemKind::Mcp,
        path: env.home.join(".claude.json"),
        state,
        command: found.ok().flatten().as_ref().and_then(registered_command),
        hook: None,
        event: None,
        fail_on: None,
    });
    let program = env.which("claude");
    let command = |argv: &[&str]| ClientCommand {
        argv: argv.iter().map(|arg| (*arg).to_owned()).collect(),
        program: program.clone(),
    };
    let remove = command(&["claude", "mcp", "remove", "--scope", "user", "trellis"]);
    let json = serde_json::to_string(&desired).unwrap_or_default();
    let add = command(&[
        "claude", "mcp", "add-json", "--scope", "user", "trellis", &json,
    ]);
    match (request.action, state) {
        (Action::Install, ItemState::Current) | (Action::Uninstall, ItemState::Absent) => {}
        (Action::Install, ItemState::Absent | ItemState::Unknown) => plan.commands.push(add),
        (Action::Install, ItemState::Different) => {
            plan.commands.push(remove);
            plan.commands.push(add);
        }
        (Action::Uninstall, _) => plan.commands.push(remove),
    }
}

/// Plan `request`. File errors are collected in [`Plan::errors`]; install and uninstall
/// refuse a plan that has any.
pub fn plan(env: &Env, request: &Request) -> Plan {
    let mut plan = Plan::default();
    let layout = Layout {
        env,
        scope: request.scope,
        checkout: request.checkout.as_deref(),
    };
    let mut all = Vec::new();
    for &client in &request.clients {
        if request.scope == Scope::Global && client.no_global().is_some() {
            continue;
        }
        if request.scope == Scope::Global && client == Client::Claude {
            claude_user_mcp(env, request, &mut plan);
        }
        all.extend(wants(client, &layout, request, &mut plan));
    }
    // Group the wants by resolved file, so a file two clients share (AGENTS.md), or one
    // reached through a symlink, is read and written once.
    let mut by_file: BTreeMap<PathBuf, (PathBuf, Vec<Want>)> = BTreeMap::new();
    for want in all {
        let real = match files::resolve(&want.path) {
            Ok(real) => real,
            Err(error) => {
                plan.errors.push(FileError {
                    path: want.path.clone(),
                    error,
                });
                continue;
            }
        };
        by_file
            .entry(real)
            .or_insert_with(|| (want.path.clone(), Vec::new()))
            .1
            .push(want);
    }
    for (real, (path, mut wants)) in by_file {
        if let Err(error) = plan_file(&layout, request, &real, &path, &mut wants, &mut plan) {
            plan.errors.push(FileError { path, error });
        }
    }
    if request.scope == Scope::Project
        && let Some(checkout) = &request.checkout
    {
        plan.tracked = git_tracked(checkout, &plan.changes);
    }
    instructions_warnings(env, request, &mut plan);
    next_steps(request, &mut plan);
    plan
}

/// The instruction block shared by several clients (the checkout's `AGENTS.md`) stays while
/// another client still has a Trellis MCP entry in that scope.
fn shared_block_kept(layout: &Layout, request: &Request, path: &Path) -> bool {
    if request.action != Action::Uninstall || layout.scope != Scope::Project {
        return false;
    }
    if path != layout.project("AGENTS.md") {
        return false;
    }
    let others: Vec<Client> = Client::ALL
        .into_iter()
        .filter(|client| !request.clients.contains(client))
        .filter(|client| {
            *client != Client::Claude
                || claude_reads_agents_md(
                    layout.checkout.unwrap_or(Path::new("/")),
                    &layout.env.home,
                )
        })
        .collect();
    if others.is_empty() {
        return false;
    }
    // The uninstall wants name every file an entry may live in (every OpenCode config of the
    // scope, not only the one install prefers).
    let probe = Request {
        action: Action::Uninstall,
        clients: others.clone(),
        hooks: Vec::new(),
        fail_on_new: None,
        ..request.clone()
    };
    let mut scratch = Plan::default();
    // The shared `.mcp.json` entry doesn't count for a client when this uninstall removes it.
    let mcp_json = layout.project(".mcp.json");
    let mcp_json_removed = (request.clients.contains(&Client::Claude)
        || request.clients.contains(&Client::Copilot))
        && shared_mcp_kept(layout, request, &mcp_json).is_none();
    others.into_iter().any(|client| {
        wants(client, layout, &probe, &mut scratch)
            .into_iter()
            .filter(|want| want.kind == ItemKind::Mcp)
            .filter(|want| !(mcp_json_removed && want.path == mcp_json))
            .any(|want| {
                read_text(&want.path)
                    .and_then(|text| want.edit.state(&text).ok())
                    .is_some_and(|(state, _)| state != ItemState::Absent)
            })
    })
}

/// Claude Code and Copilot share the checkout's `.mcp.json` entry (owner ruling B,
/// 2026-12-03). Uninstalling one of them keeps it while the other may still use it: the other
/// is detected in the checkout or on `PATH` (as install detects clients). Returns that client.
fn shared_mcp_kept(layout: &Layout, request: &Request, path: &Path) -> Option<Client> {
    if request.action != Action::Uninstall
        || layout.scope != Scope::Project
        || path != layout.project(".mcp.json")
    {
        return None;
    }
    let other = match (
        request.clients.contains(&Client::Claude),
        request.clients.contains(&Client::Copilot),
    ) {
        (true, false) => Client::Copilot,
        (false, true) => Client::Claude,
        _ => return None,
    };
    detect(layout.env, layout.checkout)
        .contains(&other)
        .then_some(other)
}

fn plan_file(
    layout: &Layout,
    request: &Request,
    real: &Path,
    path: &Path,
    wants: &mut [Want],
    plan: &mut Plan,
) -> Result<(), String> {
    if layout.scope == Scope::Project
        && let Some(checkout) = layout.checkout
        && !files::inside(real, checkout)
    {
        return Err(format!(
            "{}: {} resolves outside the checkout",
            files::FILE_REFUSED,
            path.display()
        ));
    }
    let before = files::read(real)?;
    let original = match &before {
        Some(snapshot) => String::from_utf8(snapshot.bytes.clone())
            .map_err(|_| format!("{CONFIG_INVALID}: {} is not UTF-8", path.display()))?,
        None => String::new(),
    };
    let keep_shared = shared_block_kept(layout, request, path);
    let keep_shared_mcp = shared_mcp_kept(layout, request, path);
    if let Some(other) = keep_shared_mcp {
        plan.warnings.push(format!(
            "{} keeps its trellis entry: {} shares it and may still use it here; uninstall both to remove it",
            path.display(),
            other.display()
        ));
    }
    let format = wants[0].edit.format();
    // A grade mode left to the file comes from this snapshot, the one apply rechecks, so a mode
    // changed after it stops the run with `config_changed` rather than being undone.
    let blocking = grade_blocks(&original, format, wants[0].client);
    let mut text = original.clone();
    for want in wants.iter() {
        let edit = want.edit.resolved(blocking);
        let invalid = |error: String| {
            if error.starts_with(block::MALFORMED) || error.starts_with(files::FILE_REFUSED) {
                error
            } else {
                format!("{CONFIG_INVALID}: {}: {error}", path.display())
            }
        };
        let (state, command) = edit.state(&original).map_err(invalid)?;
        // A legacy location that holds nothing is not an entry of the client's.
        let legacy_absent =
            matches!(edit, Edit::RemoveJsonServer { .. }) && state == ItemState::Absent;
        if !legacy_absent {
            let hook = edit.hook();
            // The installed grade handler's own mode, whatever install would write.
            let fail_on = match hook {
                Some((hooks::Hook::Grade, event)) => {
                    installed_handler(&original, format, hooks::Hook::Grade, event)
                        .and_then(|handler| hooks::fails_on_new(&handler))
                        .map(|new| if new { "new" } else { "none" })
                }
                _ => None,
            };
            plan.items.push(Item {
                client: want.client,
                kind: want.kind,
                path: path.to_owned(),
                state,
                command,
                hook: hook.map(|(hook, _)| hook),
                event: hook.map(|(_, event)| event),
                fail_on,
            });
        }
        text = match request.action {
            Action::Install => edit.install(&text),
            Action::Uninstall if keep_shared && matches!(edit, Edit::Block { .. }) => Ok(text),
            Action::Uninstall
                if keep_shared_mcp.is_some() && matches!(edit, Edit::JsonServer { .. }) =>
            {
                Ok(text)
            }
            Action::Uninstall => edit.uninstall(&text),
        }
        .map_err(invalid)?;
    }
    let after = if request.action == Action::Uninstall
        && before.is_some()
        && text != original
        && empty_after_uninstall(format, &text)
    {
        None
    } else if text == original {
        return Ok(());
    } else {
        Some(text.into_bytes())
    };
    if before.is_none() && after.is_none() {
        return Ok(());
    }
    plan.changes.push(files::Change {
        path: path.to_owned(),
        real: real.to_owned(),
        before,
        after,
        confine: match layout.scope {
            Scope::Project => layout.checkout.map(Path::to_path_buf),
            Scope::Global => None,
        },
    });
    Ok(())
}

/// The planned files Git tracks, read with libgit2 in this process (no Git subprocess).
fn git_tracked(checkout: &Path, changes: &[files::Change]) -> Vec<PathBuf> {
    let Ok(repo) = git2::Repository::open(checkout) else {
        return Vec::new();
    };
    let Ok(index) = repo.index() else {
        return Vec::new();
    };
    let Some(workdir) = repo.workdir().and_then(|dir| dir.canonicalize().ok()) else {
        return Vec::new();
    };
    changes
        .iter()
        .filter(|change| {
            change
                .real
                .strip_prefix(&workdir)
                .ok()
                .is_some_and(|relative| index.get_path(relative, 0).is_some())
        })
        .map(|change| change.path.clone())
        .collect()
}

/// Codex's `AGENTS.md` shadowing and truncation warnings.
fn instructions_warnings(env: &Env, request: &Request, plan: &mut Plan) {
    if !request.clients.contains(&Client::Codex) {
        return;
    }
    let dir = match (request.scope, &request.checkout) {
        (Scope::Project, Some(checkout)) => checkout.clone(),
        (Scope::Project, None) => return,
        (Scope::Global, _) => env.codex_home.clone(),
    };
    if std::fs::symlink_metadata(dir.join("AGENTS.override.md")).is_ok() {
        plan.warnings.push(format!(
            "Codex: {} shadows AGENTS.md, so Codex won't see the Trellis block",
            dir.join("AGENTS.override.md").display()
        ));
    }
    if request.action == Action::Install {
        let agents = dir.join("AGENTS.md");
        let text = plan
            .changes
            .iter()
            .find(|change| change.path == agents)
            .and_then(|change| change.after.clone())
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .or_else(|| read_text(&agents));
        if let Some(text) = text
            && let Ok(Some(found)) = block::find(&text, block::TOOLS)
            && found.start >= CODEX_DOC_MAX_BYTES
        {
            plan.warnings.push(format!(
                "Codex: the Trellis block starts past {CODEX_DOC_MAX_BYTES} bytes of {}, where Codex stops reading (project_doc_max_bytes)",
                agents.display()
            ));
        }
    }
}

fn next_steps(request: &Request, plan: &mut Plan) {
    if request.action != Action::Install || plan.is_empty() {
        return;
    }
    let changed = |client: Client, kind: ItemKind| {
        plan.items.iter().any(|item| {
            item.client == client && item.kind == kind && item.state != ItemState::Current
        })
    };
    let project = request.scope == Scope::Project;
    if project && changed(Client::Claude, ItemKind::Mcp) {
        plan.next_steps
            .push("Claude Code: start claude in the checkout and approve the trellis server from .mcp.json.".into());
    }
    if project && request.clients.contains(&Client::Codex) {
        plan.next_steps.push(
            "Codex: Codex reads .codex/ only in trusted projects; trust this project in Codex."
                .into(),
        );
    }
    if changed(Client::Codex, ItemKind::Hook) {
        plan.next_steps.push(
            "Codex: a new or changed hook runs only once you trust it in Codex's /hooks.".into(),
        );
    }
    if !project {
        plan.next_steps.push(
            "User scope leaves out --workspace: the client must start the server in the checkout. trellis doctor can't check that.".into(),
        );
    }
}

/// The clients detected for install: project markers in `checkout` and client CLIs on
/// `PATH`.
pub fn detect(env: &Env, checkout: Option<&Path>) -> Vec<Client> {
    let marker = |relative: &str| {
        checkout.is_some_and(|checkout| std::fs::symlink_metadata(checkout.join(relative)).is_ok())
    };
    let on_path = |names: &[&str]| names.iter().any(|name| env.which(name).is_some());
    Client::ALL
        .into_iter()
        .filter(|client| match client {
            Client::Claude => marker(".claude") || marker("CLAUDE.md") || on_path(&["claude"]),
            Client::Codex => marker(".codex") || marker("AGENTS.md") || on_path(&["codex"]),
            Client::Cursor => marker(".cursor") || on_path(&["cursor", "cursor-agent"]),
            Client::Copilot => marker(".vscode") || on_path(&["copilot"]),
            Client::Opencode => {
                marker("opencode.json")
                    || marker("opencode.jsonc")
                    || marker(".opencode")
                    || on_path(&["opencode"])
            }
        })
        .collect()
}

/// The clients with any Trellis entry in the scope: what uninstall removes by default. Its
/// plan is never applied.
pub fn installed(env: &Env, request: &Request) -> Vec<Client> {
    // An uninstall plan looks at every file an entry may live in, such as each OpenCode
    // config of the scope.
    let probe = Request {
        action: Action::Uninstall,
        clients: Client::ALL.to_vec(),
        hooks: hooks::Hook::ALL.to_vec(),
        ..request.clone()
    };
    let plan = plan(env, &probe);
    let mut clients: Vec<Client> = plan
        .items
        .iter()
        .filter(|item| {
            matches!(item.state, ItemState::Current | ItemState::Different)
                && !(item.kind == ItemKind::Instructions
                    && request.scope == Scope::Project
                    && item.path.ends_with("AGENTS.md"))
        })
        .map(|item| item.client)
        .collect();
    clients.sort();
    clients.dedup();
    clients
}

/// The `trellis` executable install registers: the first on `PATH`, else the running one,
/// with the warnings the preview shows.
pub fn registered_trellis(env: &Env, running: &Path) -> (PathBuf, Vec<String>) {
    let mut warnings = Vec::new();
    let chosen = match env.which("trellis") {
        Some(found) => {
            let same = found.canonicalize().ok() == running.canonicalize().ok();
            if !same {
                warnings.push(format!(
                    "{} on PATH is not the running trellis ({}); install registers the one on PATH",
                    found.display(),
                    running.display()
                ));
            }
            found
        }
        None => {
            warnings.push(format!(
                "trellis is not on PATH; install registers the running executable {}",
                running.display()
            ));
            running.to_owned()
        }
    };
    if is_target_build(&chosen)
        || chosen
            .canonicalize()
            .is_ok_and(|real| is_target_build(&real))
    {
        warnings.push(format!(
            "{} is a Cargo target/ build; install the release binary and rerun so clients keep working after a rebuild",
            chosen.display()
        ));
    }
    (chosen, warnings)
}

/// Whether `path` is a Cargo build: under `target/debug` or `target/release`, or in a
/// profile directory of a target directory elsewhere (`CARGO_TARGET_DIR`), which Cargo marks
/// with `CACHEDIR.TAG` or `.rustc_info.json`.
pub fn is_target_build(path: &Path) -> bool {
    let parts: Vec<_> = path.components().collect();
    let named = parts.windows(2).any(|pair| {
        pair[0].as_os_str() == "target"
            && matches!(pair[1].as_os_str().to_str(), Some("debug" | "release"))
    });
    let marked = path
        .parent()
        .filter(|profile| {
            matches!(
                profile.file_name().and_then(|name| name.to_str()),
                Some("debug" | "release")
            )
        })
        .and_then(Path::parent)
        .is_some_and(|target| {
            target.join("CACHEDIR.TAG").is_file() || target.join(".rustc_info.json").is_file()
        });
    named || marked
}

/// The plan as JSON for `--json` and the text preview.
pub fn plan_json(request: &Request, plan: &Plan) -> Value {
    let files: Vec<Value> = plan
        .changes
        .iter()
        .map(|change| {
            let before = change
                .before
                .as_ref()
                .map(|snapshot| String::from_utf8_lossy(&snapshot.bytes).into_owned());
            let after = change
                .after
                .as_ref()
                .map(|bytes| String::from_utf8_lossy(bytes).into_owned());
            let change_kind = match (&change.before, &change.after) {
                (None, _) => "create",
                (Some(_), None) => "delete",
                (Some(_), Some(_)) => "modify",
            };
            json!({
                "path": change.path,
                "resolvedPath": change.real,
                "change": change_kind,
                "tracked": plan.tracked.contains(&change.path),
                "diff": diff::unified(&change.path.to_string_lossy(), before.as_deref(), after.as_deref()),
            })
        })
        .collect();
    json!({
        "action": request.action,
        "scope": request.scope,
        "agents": request.clients,
        "trellis": request.trellis,
        "hooks": request.hooks,
        "failOn": request.fail_on_new.map(|new| if new { "new" } else { "none" }),
        "files": files,
        "commands": plan.commands,
        "items": plan.items,
        "warnings": plan.warnings,
        "nextSteps": plan.next_steps,
    })
}

/// `path` as the preview shows it: relative to the checkout when inside it.
fn shown(request: &Request, path: &Path) -> String {
    request
        .checkout
        .as_deref()
        .and_then(|checkout| path.strip_prefix(checkout).ok())
        .map_or_else(
            || path.display().to_string(),
            |relative| relative.display().to_string(),
        )
}

/// The text preview of a plan.
pub fn render_preview(request: &Request, plan: &Plan) -> String {
    let mut out = String::new();
    let verb = match request.action {
        Action::Install => "install",
        Action::Uninstall => "uninstall",
    };
    let names: Vec<&str> = request
        .clients
        .iter()
        .map(|client| client.as_str())
        .collect();
    out.push_str(&format!(
        "trellis {verb} ({} scope) for: {}\n",
        match request.scope {
            Scope::Project => "project",
            Scope::Global => "user",
        },
        names.join(", ")
    ));
    if let Some(checkout) = &request.checkout
        && request.scope == Scope::Project
    {
        out.push_str(&format!("checkout: {}\n", checkout.display()));
    }
    for change in &plan.changes {
        let before = change
            .before
            .as_ref()
            .map(|snapshot| String::from_utf8_lossy(&snapshot.bytes).into_owned());
        let after = change
            .after
            .as_ref()
            .map(|bytes| String::from_utf8_lossy(bytes).into_owned());
        let what = match (&change.before, &change.after) {
            (None, _) => "create",
            (Some(_), None) => "delete",
            (Some(_), Some(_)) => "modify",
        };
        let label = shown(request, &change.path);
        out.push_str(&format!("\n{what} {label}"));
        if change.real != change.path {
            out.push_str(&format!(" (-> {})", shown(request, &change.real)));
        }
        if plan.tracked.contains(&change.path) {
            out.push_str("  [tracked by Git: this change would be committed and shared]");
        }
        out.push('\n');
        out.push_str(&diff::unified(&label, before.as_deref(), after.as_deref()));
    }
    for command in &plan.commands {
        match &command.program {
            Some(_) => out.push_str(&format!("\nrun: {}\n", command.display())),
            None => out.push_str(&format!("\nrun this yourself: {}\n", command.display())),
        }
    }
    if !plan.warnings.is_empty() {
        out.push_str("\nWarnings:\n");
        for warning in &plan.warnings {
            out.push_str(&format!("- {warning}\n"));
        }
    }
    if !plan.next_steps.is_empty() {
        out.push_str("\nNext:\n");
        for step in &plan.next_steps {
            out.push_str(&format!("- {step}\n"));
        }
    }
    out
}

/// What applying a plan did.
#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Applied {
    pub written: Vec<PathBuf>,
    pub deleted: Vec<PathBuf>,
    pub ran: Vec<String>,
    pub printed: Vec<String>,
}

/// Apply `plan`: each file atomically, then the client commands. On a failure the error lists
/// what was already written; a rerun converges. `before_commit` is the test hook of
/// [`files::apply`].
pub fn apply(plan: &Plan, before_commit: &mut dyn FnMut(&Path)) -> Result<Applied, String> {
    let mut applied = Applied::default();
    let partial = |applied: &Applied, error: String| {
        if applied.written.is_empty() && applied.deleted.is_empty() && applied.ran.is_empty() {
            error
        } else {
            let done: Vec<String> = applied
                .written
                .iter()
                .chain(&applied.deleted)
                .map(|path| path.display().to_string())
                .chain(applied.ran.iter().cloned())
                .collect();
            format!("{error}; already done: {}", done.join(", "))
        }
    };
    for change in &plan.changes {
        files::apply(change, before_commit).map_err(|error| partial(&applied, error))?;
        if change.after.is_some() {
            applied.written.push(change.path.clone());
        } else {
            applied.deleted.push(change.path.clone());
        }
    }
    for command in &plan.commands {
        let Some(program) = &command.program else {
            applied.printed.push(command.display());
            continue;
        };
        let output = std::process::Command::new(program)
            .args(&command.argv[1..])
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(|error| {
                partial(
                    &applied,
                    format!("{CLIENT_COMMAND_FAILED}: {}: {error}", command.display()),
                )
            })?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let tail: String = stderr.trim().chars().take(512).collect();
            return Err(partial(
                &applied,
                format!(
                    "{CLIENT_COMMAND_FAILED}: `{}` exited with {}: {tail}",
                    command.display(),
                    output.status
                ),
            ));
        }
        applied.ran.push(command.display());
    }
    Ok(applied)
}
