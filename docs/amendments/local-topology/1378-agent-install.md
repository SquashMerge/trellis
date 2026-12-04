# Amendment (#1378): what `trellis install` writes

- **Issue:** [#1378](https://github.com/SquashMerge/trellis/issues/1378)
- **Owner ruling:** the #1378 design note's ten recommendations, approved by the owner on 2026-12-03: install writes only the client files for the chosen clients and scope, after preview and confirmation; it never writes Trellis state; it never executes a command read from a config file, and runs only an installed client CLI.
- **Date:** 2026-12-03
- **Review:** folds in the Prime and trellisbot findings on PR #1503 (preview before confirmation, apply-time recheck, user content, precedence and routing) and the owner's Copilot ruling B (2026-12-03: register in the workspace-root `.mcp.json`).
- **Ratification:** Ratified by the supervisor on 2026-12-03 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's 2026-12-03 #1378 rulings (all ten design recommendations, Copilot ruling B), as confirmed in review.
- **Amends:** [T02 — Locations and store responsibilities](../../local-topology.md#t02--locations-and-store-responsibilities)

T02 lists the state Trellis owns. `trellis install` and `trellis uninstall` (#1378) add no
row to it, and this rule bounds what they may write instead.

- **Only client files.** Install and uninstall write only the client configuration and
  instruction files listed for the selected clients and scope in
  [agent setup](../../agent-install.md): MCP registrations, the `trellis:tools` managed block
  (or a file Trellis wholly owns, such as `.claude/rules/trellis.md`) and, with `--hooks`, the
  events hook. They never write `<cache>`, `<data>`, the index, a lock or the daemon, and need
  no daemon.
- **Only after preview and confirmation.** Every change is planned first. The whole plan
  (each file's diff, with files Git tracks flagged, every client command, the warnings) is
  shown before the question. Nothing is written unless the user confirms on a terminal or
  passes `--yes`; without a terminal and without `--yes` they refuse with
  `confirmation_required`. With `--json` and without `--yes` they print the plan as JSON and
  refuse with `confirmation_required`: JSON mode never asks and never applies. A plan in which
  any file fails (a parse error, a malformed managed block, a hard link, a symlink out of the
  checkout) writes nothing.
- **Recheck at apply time.** The checkout can change while the user reads the preview, for
  example a directory replaced by `git checkout`. Before anything is created for a file, after
  its directory is made and again before the rename, its path must still resolve to the
  planned file, inside the checkout for project scope; otherwise the run stops with
  `config_changed` and creates nothing outside. This covers ordinary changes (T00); hostile
  replacement of ancestors by the same user stays out of scope.
- **User content stays.** Install and uninstall change only Trellis's own entries. Comments
  are kept, including in a container left empty (which then stays), and a hook group with
  fields, handlers or comments of its own is the user's: only the Trellis handler in it is
  edited.
- **Effective, or reported.** Where the client merges several config files, install writes
  where its entry takes effect and reports, in the preview and in `trellis doctor`, any file
  the client prefers that registers a different entry, rather than reporting success.
  Claude Code and Copilot share the checkout's `.mcp.json` entry (owner ruling, 2026-12-03);
  uninstalling one keeps it while the other may still use it, as the shared `AGENTS.md` block
  is kept, and an entry an earlier install wrote to `.vscode/mcp.json` is removed by install and
  uninstall, in the preview. Uninstall, its choice of clients when `--agents` is omitted, and the check whether the shared
  `AGENTS.md` block is still needed all look at every file of the scope an entry may live in
  (such as each OpenCode config), not only the one install prefers. Uninstall removes Trellis
  entries from all of them, and from every route install may have used (Claude Code's `AGENTS.md` block and `.claude/rules/trellis.md`). Claude's routing
  counts `CLAUDE.md` files above the checkout and reads imports as Claude does (CommonMark code
  spans, which may cross line endings within a paragraph, and fences skipped; outside a code span,
  a backtick after an odd run of backslashes is escaped; inside a span, backslashes are literal); an import it can't prove routes Claude to the owned rules file,
  which always loads. Where client behaviour depends on what the files can't show (a client
  version or setting), doctor says so.
- **No command from a config file.** They, and `trellis doctor`, never execute a command read
  from a configuration file. The only process install runs is the installed `claude` CLI found
  on `PATH`, for Claude Code's user scope (`claude mcp add-json --scope user` and
  `claude mcp remove --scope user`), and the command is shown in the preview first. The
  `trellis` they register is the one on `PATH`, with a warning when it is a Cargo `target/`
  build or not the running executable.
- **Faults.** Each file is replaced atomically (temporary file, fsync, rename, directory
  fsync), keeping its mode. A file that changed since planning stops the run with
  `config_changed`, keeping the files already written; a rerun converges. Client files are
  untrusted repository content: reads are bounded (1 MiB) and malformed input is a typed
  refusal, never a crash.
