# Set up coding agents

`trellis install` sets up coding agents to use Trellis in one command. For each client you
choose it:

1. registers the read-only `trellis mcp` server in the client's own config format;
2. adds a short usage block to the client's instruction file, between
   `<!-- trellis:tools begin -->` and `<!-- trellis:tools end -->`;
3. with `--hooks`, adds hooks (Claude Code and Codex only): the
   [events prompt hook](#events-in-the-prompt-clients-without-mcp-events) and the
   [grade hook](#grade-each-turn), which checks each agent turn against the
   rules.

Run this inside your repository, then see [After installing](#after-installing):

```sh
trellis install --agents claude,codex
```

Other commands:

| Command | What it does |
|---|---|
| `trellis install --agents claude --hooks` | Also adds both hooks |
| `trellis install --agents claude --hooks grade --fail-on new` | Adds only the grade hook, blocking |
| `trellis install --agents claude,codex --global` | Sets up every project (user scope) |
| `trellis uninstall --agents codex` | Removes what install wrote |
| `trellis doctor` | Prints a read-only report |

## How it works

- **Preview first.** Install plans every change before writing anything, then shows a diff
  for each file and any client command it would run. Files Git tracks are flagged, because
  those changes would be committed and shared. It then asks once. `--yes` skips the question
  (scripts must also name `--agents`); without a terminal and without `--yes` it refuses with
  `confirmation_required`. `--dry-run` prints the plan and exits. `--json` prints the plan,
  and the result, as JSON; without `--yes` it prints the plan and refuses with
  `confirmation_required`, so JSON mode never asks and never applies.
- **Which clients.** `--agents` takes `claude`, `codex`, `cursor`, `copilot` and `opencode`,
  comma-separated. Without it, install uses the clients it detects from the checkout
  (`.claude/`, `.codex/`, `AGENTS.md`, `.cursor/`, `.vscode/`, `opencode.json[c]`,
  `.opencode/`) and from client CLIs on `PATH`, and lists them in the preview. Uninstall
  without `--agents` removes the clients that have Trellis entries.
- **All or nothing per plan.** If any file can't be planned, nothing is written. That covers
  a file that doesn't parse, a malformed managed block, a hard-linked file, a file larger than
  1 MiB, or, in project scope, a symlink that leads out of the checkout.
- **Safe writes.** Each file is replaced atomically and keeps its mode. Comments, key order,
  indentation, CRLF line endings and a byte order mark outside the Trellis entry are kept.
  If a file changed after the plan was made (say the client saved its settings meanwhile), or
  its path no longer leads to the planned file inside the checkout (say a directory was
  replaced), install stops with `config_changed` before writing that file; rerun it.
- **Idempotent.** A rerun with nothing to change prints "Nothing to change." and writes
  nothing. After a Trellis upgrade or a new binary path, a rerun updates the entries in place.
- **What it registers.** The `trellis` on your `PATH`, by absolute path, because GUI clients
  don't use your shell's `PATH`. The preview warns when that's a Cargo `target/` build or not
  the `trellis` you ran. Project scope adds `--workspace <checkout>`, so the server can't pick
  the wrong checkout.
- **What it never does.** It writes no Trellis state and needs no daemon. It never runs a
  command it reads from a config file. The only program it runs is the installed `claude`
  CLI, for Claude Code's user scope.

## Per client

| Client | MCP server | Instructions | `--hooks` (events, grade) |
|---|---|---|---|
| Claude Code | `.mcp.json`, `mcpServers.trellis` with `type: "stdio"`, shared with Copilot. User scope: runs `claude mcp add-json --scope user trellis '<json>'` (or prints it when `claude` isn't installed). | The `AGENTS.md` block when Claude reads `AGENTS.md`: no `CLAUDE.md`, `.claude/CLAUDE.md` or `CLAUDE.local.md` in the checkout or any directory above it, or one of the checkout's that links to `AGENTS.md` or imports it with `@AGENTS.md` (outside code spans and fenced or indented code; an import that can't be proved doesn't count). Otherwise `.claude/rules/trellis.md`, a file Trellis owns, which always loads. Install never creates a `CLAUDE.md`. User scope: `~/.claude/rules/trellis.md`. | `.claude/settings.local.json`. User scope: `~/.claude/settings.json`, with `--workspace "$CLAUDE_PROJECT_DIR"`. |
| Codex | `.codex/config.toml`, `[mcp_servers.trellis]`. Codex reads it only in trusted projects. User scope: `$CODEX_HOME/config.toml` (default `~/.codex`). | The `AGENTS.md` block. User scope: `$CODEX_HOME/AGENTS.md`. Warns when `AGENTS.override.md` shadows it, or when the block starts past Codex's 32 KiB `project_doc_max_bytes`. | `.codex/hooks.json`, or inline `[[hooks.UserPromptSubmit]]` and `[[hooks.Stop]]` in `config.toml` when that file already declares `[hooks]`. User scope: `$CODEX_HOME/hooks.json`, without `--workspace` (Codex runs hooks in the session's directory). Trust the hooks in Codex's `/hooks`. |
| Cursor | `.cursor/mcp.json`, `mcpServers.trellis` with `type: "stdio"`. No user scope. | The `AGENTS.md` block. | None. |
| Copilot (VS Code) | The workspace-root `.mcp.json`, `mcpServers.trellis` with `type: "stdio"`: the same entry Claude Code uses. An entry an earlier install wrote to `.vscode/mcp.json` is moved: install and uninstall remove it there, shown in the preview. No user scope. | The `AGENTS.md` block. | None. |
| OpenCode | `mcp.servers.trellis` with `type: "local"`, in the checkout's config OpenCode merges last: `.opencode/opencode.json[c]` if it exists, else `opencode.json[c]`, else a new `opencode.json`. User scope: `$XDG_CONFIG_HOME/opencode/` (default `~/.config/opencode/`). | The `AGENTS.md` block. User scope: `~/.config/opencode/AGENTS.md`; install warns when creating it switches off OpenCode's fallback to `~/.claude/CLAUDE.md`. | None. |

Copilot follows VS Code's current MCP reference (dated 12/2/2026): `.vscode/mcp.json` belongs
to VS Code's Local harness, which is deprecated and to be removed in February 2027, while the
Copilot harness reads the workspace-root `.mcp.json` directly (owner ruling, 2026-12-03).

### Hooks

`--hooks` takes a comma-separated list; a bare `--hooks` installs every hook:

- **`events`**: one `UserPromptSubmit` handler, `trellis events pending --hook-input`, ending
  with the marker `# trellis:events`. Its text doesn't change between Trellis versions, so
  Codex keeps trusting it.
- **`grade`**: handlers running the same `trellis hook grade --client <client>` command,
  ending with `# trellis:grade`. The `UserPromptSubmit` one records where the turn started
  (timeout 10 s); the `Stop` one grades the turn (timeout 45 s: its default 30 s wait plus
  15 s). For Claude Code, `SubagentStart` (10 s) and `SubagentStop` (45 s) do the same for
  each subagent's own turn. See [Grade each turn](#grade-each-turn).
  - `--fail-on new` makes it block a stop, once per distinct result, when the turn added a
    deviation; `--fail-on none` switches back to reporting only. It needs the grade hook in
    `--hooks`. Without `--fail-on`, a rerun keeps the mode the installed hook has.

Each handler goes in a group of its own, beside any groups you have on the same event. Project
scope adds `--workspace <checkout>`, used only when the hook input has no `cwd`.

Cursor and Copilot have no user scope here, because their user files have no way to name the
checkout. Hooks exist only for Claude Code and Codex: Cursor's and Copilot's prompt hooks
can't add context to the prompt the way Trellis needs, and OpenCode's hooks are plugins.

**What the files can't show.** Claude Code reads `AGENTS.md` directly only from v2.1.277,
with its default instruction setting; doctor says so when the block relies on that. OpenCode
merges every config it finds, and `.opencode/` configs (including ones above the checkout)
override direct ones; install and doctor report a config OpenCode prefers that registers a
different `trellis` server, and a `opencode.json`/`opencode.jsonc` pair in one directory,
whose order isn't documented. Uninstall removes Trellis entries from every OpenCode config of
the scope, and an entry in any of them counts when uninstall picks clients by default or
decides whether the shared `AGENTS.md` block is still needed.

User scope (`--global`) leaves out `--workspace` and relies on the client starting the server
in the checkout you open. `trellis doctor` can't check that.

### After installing

- **Claude Code:** start `claude` in the checkout and approve the `trellis` server from
  `.mcp.json`.
- **Codex:** trust the project, since Codex reads `.codex/` only in trusted projects, and
  trust each new or changed hook in `/hooks`. The grade hook has two handlers to trust in Codex.

## The managed block

Each marker is a whole line, and each writer replaces only its own block: `tools` is
install's, and `rules` holds the rules summary that the `trellis_propose_rules` prompt asks
the agent to propose
([#1371](amendments/mcp-readonly-pilot-contract/1371-rules-summary-block.md)); install never
writes it. A new block goes at the end of the file after one blank line. A file with a
marker that isn't on a line of its own, a begin without an end, an end without a begin, a
duplicate block or a nested one is refused (`managed_block_malformed`) and left untouched.
The tools block's text comes from the binary, so it always matches the tools.

`AGENTS.md` is shared by several clients. Uninstalling one client keeps the block while
another client still has a Trellis MCP entry in the checkout.

## Uninstall

`trellis uninstall` removes exactly what install added: the MCP entry, the block and its one
blank line, every Trellis hook handler (events and grade, found by marker on each event), and
any container install created that is left empty. For a file that
had no Trellis entries before install, uninstall restores it byte for byte, with three
exceptions:

1. A file left with nothing in it (no content, or an empty JSON object with no comments) is
   deleted. So a file that was empty before install disappears.
2. A file that had no final line ending gains one, where install appended to its end
   (instruction files and Codex's `config.toml`).
3. A pre-existing empty `mcpServers: {}` (or `servers`, `mcp.servers`, `hooks`) is removed,
   unless it holds a comment.

Claude Code and Copilot share the `.mcp.json` entry. Uninstalling one of them keeps it while
the other may still use it (detected in the checkout, `.claude/`, `CLAUDE.md` or `.vscode/`, or
its CLI on `PATH`), and the preview says so; uninstall both to remove it.

Uninstall never removes user content: comments stay, and a hook group with fields, handlers or
comments of its own keeps them; only the Trellis handler in it goes. For Claude Code it looks at both
instruction routes, so a block written before a `CLAUDE.md` appeared is still removed.

Install keeps no record of what it did, so a Trellis entry that was there before install (for
example one you added by hand) is removed, not restored. Claude Code's user-scope server is
removed with `claude mcp remove --scope user trellis`; Claude rewrites `~/.claude.json` itself,
so that file is outside the byte-for-byte guarantee. Install doesn't remove directories it
created, such as `.cursor/`.

## Doctor

`trellis doctor` reports, for each client in the project and user scope, whether its MCP
entry, block and each hook handler are present and current, by hook and event, and the grade
hook's mode (`fail-on new`). A grade hook with only one of its two handlers isn't clean,
because it can't grade. "Clean" means `trellis install` would change
nothing for the clients that have Trellis entries. It also checks that each registered
command is an executable file and whether it is the `trellis` you ran (it compares paths and
never runs them), whether Claude Code's `disableAllHooks` is in effect, whether a `CLAUDE.md`
hides the `AGENTS.md` block from Claude, and the Codex `AGENTS.md` warnings above. It asks a
running daemon when the events hook last polled this checkout, and how many turns the grade
hook has recorded here and when a grade last found one of them (a grade attempt, whatever its outcome); it never starts the daemon. Codex hook trust lives in Codex, so doctor can only remind you of it.

It is read-only, needs no daemon, takes `--json` and always exits 0.

## Manual MCP client configuration

Use the examples below when you configure a client by hand or use a client that `trellis install` does not manage (such as Claude Desktop or Antigravity). Replace example paths with the absolute paths to your `trellis` binary and checkout.

### Claude Code

Create `.mcp.json` at the repository root:

```json
{
  "mcpServers": {
    "trellis": {
      "command": "/absolute/path/to/trellis",
      "args": ["mcp", "--workspace", "/absolute/path/to/repo"]
    }
  }
}
```

Start `claude` in the repository and approve the `trellis` server. `claude mcp list` shows its status.

### Claude Desktop

Edit `~/Library/Application Support/Claude/claude_desktop_config.json` (**Settings → Developer → Edit Config**), then restart the app. Desktop does not start in your repository and does not use your shell's `PATH`, so both paths must be absolute:

```json
{
  "mcpServers": {
    "trellis": {
      "command": "/absolute/path/to/trellis",
      "args": ["mcp", "--workspace", "/absolute/path/to/repo"]
    }
  }
}
```

### Antigravity (`agy`) and text-only MCP clients

Some MCP clients, including Google's Antigravity (`agy`), show the model only a tool result's `content[0].text` and ignore `structuredContent`. Pass `--text-results` so the full JSON answer is placed in the text block (`structuredContent` and output schemas are omitted, so the data is still sent once). Without `--text-results`, the agent sees only a short summary line.

Put this in `.agents/mcp_config.json` at the repository root, or in `~/.gemini/config/mcp_config.json` for every project:

```json
{
  "mcpServers": {
    "trellis": {
      "command": "/absolute/path/to/trellis",
      "args": ["mcp", "--workspace", "/absolute/path/to/repo", "--text-results"]
    }
  }
}
```

`--text-results` cannot be combined with `--full-output-schemas`. Leave `--text-results` out for clients that read `structuredContent` (such as Claude Code, Codex, Cursor, Copilot, and OpenCode).

Observed limits in `agy` 1.6.1:

- **Long answers spill to a file:** a 5 KB answer was shown inline, while a 12 KB answer was saved to a file for the agent to read. Compact `trellis_explore` pages under `--text-results` normally stay under 10 KB so they display inline.
- **File reads stop at 46,080 bytes:** `agy` tells the agent when a read is truncated so it can continue from the offset; no rows are lost.
- **Timeouts:** documented defaults are 3 minutes per call and 5 minutes to connect.

### MCP skills

Trellis ships four MCP skills inside the binary so they always match its tools: `trellis:explore-checkout`, `trellis:impact-analysis`, `trellis:evidence-freshness`, and `trellis:propose-rules`.

- **Claude Code** versions with MCP skills support load them on demand.
- **OpenCode** v2.4.3 and later loads them when `"experimental": {"mcp_skills": true}` is set in its config or `OPENCODE_FLAGS=mcp_skills` is set. Skills appear as `<server>:<skill>`.
- Clients without MCP skills support (such as Claude Desktop) still get all three MCP tools (`trellis_explore`, `trellis_search`, `trellis_show`) and the `trellis_propose_rules` prompt.

## Events in the prompt (clients without MCP Events)

Clients with MCP Events receive pushed notifications when semantic evidence becomes fresh, when rules deviations change, or when a producer needs attention. For clients without MCP Events, a prompt hook runs `trellis events pending` to print unseen events as short sentences (one per line) and mark them delivered.

- **First poll:** registers the session and prints nothing, so older events are not reported.
- **Limits:** sessions stay in memory for 1 hour after their last poll (at most 32 sessions daemon-wide). At most 16 events are printed per poll. `--format json` prints a JSON array of `{name, timestamp, message}`.
- **Read-only:** never starts the daemon and never starts a producer. Events arrive only while the checkout is active (for example, through MCP or the web app).

**Claude Code manual setup** (or run `trellis install --agents claude --hooks events`): add to `.claude/settings.local.json` in the repository. Keep that file and the `# trellis:events` ending: `install`, `doctor` and `uninstall` find the hook by them. `--hook-input` reads `session_id` from stdin JSON (at most 64 KiB), and `|| true` ensures a stopped daemon never blocks a prompt:

```json
{
  "hooks": {
    "UserPromptSubmit": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "/absolute/path/to/trellis events pending --hook-input --workspace /absolute/path/to/repo 2>/dev/null || true # trellis:events",
            "timeout": 10
          }
        ]
      }
    ]
  }
}
```

Example line shown to the agent:

```text
Trellis: JavaScript semantic evidence is fresh at index revision 42 (it was possibly stale). trellis_explore {target:".",kind:"workspace",aspects:["declaration"]} has the details.
```

## Grade each turn

`trellis hook grade` checks every agent turn against `.trellis/rules.toml` so the agent learns about new architecture deviations before ending its turn.

- **How it works:** on prompt submit, it records the turn's starting baseline and prints nothing. On stop, it diffs the settled working tree against that baseline and prints only what changed (up to 20 rows, 4,096 bytes). If no deviations changed, it prints nothing.
- **New deviations:** shown to the agent once per distinct result so it can fix them. Pass `--fail-on new` to block the stop until fixed; the hook still allows the stop if the exact same result repeats.
- **Fixed-only or unchecked turns:** shown to you only as one line (for example: no daemon running, index catching up, rules building, or invalid rules file). The hook never fails a turn on an error, never starts the daemon, and always exits `0`.
- **Scope:** grades the entire working tree (committed or uncommitted), including any edits you make in your editor during the turn.
- **Long turns and bounds:** the daemon keeps up to 32 turn baselines in memory (1-hour idle TTL) and borrows up to 4 full starting rules results so long turns grade reliably. Past 4 borrowed results, a baseline keeps only its starting revision, which Trellis retains for about 15 minutes after the first edit; a longer turn then reports `turn start no longer retained`.
- **Workspace and timeout:** reads `cwd` from hook stdin JSON (up to 1 MiB) so it follows an agent into a worktree; `--workspace` is a fallback when `cwd` is absent. `--wait-secs` bounds the stop wait (default `30`, range `1`–`120`). Set each hook's client `timeout` above Trellis's bound (`10` s for prompt/start hooks whose bound is 2 s; `45` s for stop hooks with default 30 s wait).
- **Claude Code subagents:** `SubagentStart` and `SubagentStop` grade each subagent by `agent_id`. Subagents in the same checkout can't be told apart: each one's report covers every edit made in that checkout while it ran, and the main agent's `Stop` report covers them again. A subagent with `isolation: worktree` may still report the main checkout's `cwd` to hooks, so it may be graded there or get `no turn baseline`.

**Claude Code manual setup** (or run `trellis install --agents claude --hooks grade`): add to `.claude/settings.local.json` in the repository. Keep that file and the `# trellis:grade` ending: `install`, `doctor` and `uninstall` find each handler by them:

```json
{
  "hooks": {
    "UserPromptSubmit": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "/absolute/path/to/trellis hook grade --client claude --workspace /absolute/path/to/repo 2>/dev/null || true # trellis:grade",
            "timeout": 10
          }
        ]
      }
    ],
    "Stop": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "/absolute/path/to/trellis hook grade --client claude --workspace /absolute/path/to/repo 2>/dev/null || true # trellis:grade",
            "timeout": 45
          }
        ]
      }
    ],
    "SubagentStart": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "/absolute/path/to/trellis hook grade --client claude --workspace /absolute/path/to/repo 2>/dev/null || true # trellis:grade",
            "timeout": 10
          }
        ]
      }
    ],
    "SubagentStop": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "/absolute/path/to/trellis hook grade --client claude --workspace /absolute/path/to/repo 2>/dev/null || true # trellis:grade",
            "timeout": 45
          }
        ]
      }
    ]
  }
}
```

**Codex manual setup** (or run `trellis install --agents codex --hooks grade`): add to `.codex/hooks.json` with `--client codex` and trust both handlers in Codex's `/hooks`. Because Codex has no non-continuing way to deliver a stop-hook report to the agent, a new deviation continues the turn once per distinct result:

```json
{
  "hooks": {
    "UserPromptSubmit": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "/absolute/path/to/trellis hook grade --client codex --workspace /absolute/path/to/repo 2>/dev/null || true # trellis:grade",
            "timeout": 10
          }
        ]
      }
    ],
    "Stop": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "/absolute/path/to/trellis hook grade --client codex --workspace /absolute/path/to/repo 2>/dev/null || true # trellis:grade",
            "timeout": 45
          }
        ]
      }
    ]
  }
}
```
