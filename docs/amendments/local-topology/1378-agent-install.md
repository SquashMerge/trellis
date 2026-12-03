# Amendment (#1378): what `trellis install` writes

- **Issue:** [#1378](https://github.com/SquashMerge/trellis/issues/1378)
- **Owner ruling:** the #1378 design note's ten recommendations, approved by the owner on 2026-12-03: install writes only the client files for the chosen clients and scope, after preview and confirmation; it never writes Trellis state; it never executes a command read from a config file, and runs only an installed client CLI.
- **Date:** 2026-12-03
- **Ratification:** proposed, for ratification under the supervisor's delegation
- **Amends:** [T02 — Locations and store responsibilities](../../local-topology.md#t02--locations-and-store-responsibilities)

T02 lists the state Trellis owns. `trellis install` and `trellis uninstall` (#1378) add no
row to it, and this rule bounds what they may write instead.

- **Only client files.** Install and uninstall write only the client configuration and
  instruction files listed for the selected clients and scope in
  [agent setup](../../agent-install.md): MCP registrations, the `trellis:tools` managed block
  (or a file Trellis wholly owns, such as `.claude/rules/trellis.md`) and, with `--hooks`, the
  events hook. They never write `<cache>`, `<data>`, the index, a lock or the daemon, and need
  no daemon.
- **Only after preview and confirmation.** Every change is planned first and shown as a diff.
  Nothing is written unless the user confirms on a terminal or passes `--yes`; without a
  terminal and without `--yes` they refuse with `confirmation_required`. A plan in which any
  file fails (a parse error, a malformed managed block, a hard link, a symlink out of the
  checkout) writes nothing.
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
