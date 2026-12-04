# Amendment (#1378): the events hook reads its session from the hook input

- **Issue:** [#1378](https://github.com/SquashMerge/trellis/issues/1378)
- **Owner ruling:** adopt A1 (`trellis events pending --hook-input`), so installed hooks don't depend on `jq` or shell quoting (owner, 2026-12-03, recommendation 7 of the #1378 design note).
- **Date:** 2026-12-03
- **Ratification:** Ratified by the supervisor on 2026-12-03 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's 2026-12-03 #1378 rulings (all ten design recommendations, Copilot ruling B), as confirmed in review.
- **Amends:** [Protocol, negotiation and transport](../../mcp-readonly-pilot-contract.md#protocol-negotiation-and-transport)

This extends [#1463's events hook](1463-events-prompt-hook.md). Everything else in #1463 is
unchanged: what a poll prints, registration, retention, failures and the daemon protocol.

- **Option.** `trellis events pending --hook-input [--workspace <path>] [--format text|json]`
  reads the client hook's JSON input from stdin and takes the session ID from its
  `session_id` member, as Claude Code's and Codex's `UserPromptSubmit` hooks provide it.
  `--hook-input` and `--session` are mutually exclusive, and one of them is required.
- **Bounds.** The input is at most 64 KiB. It must be a JSON object whose `session_id` is a
  string that passes #1463's session rule: 1 to 128 bytes of printable ASCII (0x20–0x7E).
  Other members are ignored. Input that is longer, not JSON, not an object, or without a
  valid `session_id` is `invalid_request` on stderr; nothing is printed on stdout, nothing is
  sent to the daemon, and the exit status is non-zero. The installed hook appends `|| true`,
  so this never blocks a prompt.
- **Installed hook.** `trellis install --hooks` (#1378) writes
  `<trellis> events pending --hook-input --workspace <checkout> 2>/dev/null || true # trellis:events`,
  with no `jq` and no `$(…)`. In Claude Code's user scope the workspace is
  `"$CLAUDE_PROJECT_DIR"`; in Codex's user scope `--workspace` is left out, because Codex runs
  hooks in the session's working directory.
