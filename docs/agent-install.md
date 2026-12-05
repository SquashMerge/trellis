# Set up coding agents

`trellis install` sets up coding agents to use Trellis in one command. For each client you
choose it:

1. registers the read-only `trellis mcp` server in the client's own config format;
2. adds a short usage block to the client's instruction file, between
   `<!-- trellis:tools begin -->` and `<!-- trellis:tools end -->`;
3. with `--hooks`, adds hooks (Claude Code and Codex only): the
   [events prompt hook](quickstart.md#events-in-the-prompt-clients-without-mcp-events) and the
   [grade hook](quickstart.md#grade-each-turn), which checks each agent turn against the
   rules.

```sh
trellis install --agents claude,codex          # this checkout (project scope)
trellis install --agents claude --hooks        # also both hooks
trellis install --agents claude --hooks grade --fail-on new  # only the grade hook, blocking
trellis install --agents claude,codex --global # every project (user scope)
trellis uninstall --agents codex               # remove what install wrote
trellis doctor                                 # read-only report
```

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
  each subagent's own turn. See [Grade each turn](quickstart.md#grade-each-turn).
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
