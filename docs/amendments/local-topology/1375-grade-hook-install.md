# Amendment (#1375): install writes the grade hook

- **Issue:** [#1375](https://github.com/SquashMerge/trellis/issues/1375)
- **Owner ruling:** the #1375 design note, approved by the owner on 2026-12-04, §3.11 and recommendation 8: `trellis install --hooks events,grade`, a bare `--hooks` meaning every hook; `--fail-on new` only with the grade hook; uninstall and doctor reused as they are.
- **Date:** 2026-12-04
- **Ratification:** Ratified by the supervisor on 2026-12-05 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's 2026-12-04 approval of the #1375 design note (Q8 install surface, part 2 of 3), with the mode-retention and sh-faithful command-reading refinements confirmed in Prime2's source review.
- **Amends:** [T02 — Locations and store responsibilities](../../local-topology.md#t02--locations-and-store-responsibilities), [Protocol, negotiation and transport](../../mcp-readonly-pilot-contract.md#protocol-negotiation-and-transport)

This extends [#1378's install rule](1378-agent-install.md), whose "with `--hooks`, the events
hook" now reads "with `--hooks`, the hooks it names". Everything else in that rule holds for
the new handlers unchanged: only client files, only after preview and confirmation, the
apply-time recheck, user content kept, no command run from a config file, no Trellis state.

- **Which hooks.** `--hooks` takes a list, `events,grade`; a bare `--hooks` means both.
  `events` is #1463's prompt hook, with its command text unchanged, so Codex's trust in it
  holds. `grade` is [#1375's turn grading](../mcp-readonly-pilot-contract/1375-turn-grading-hook.md):
  two handlers running one command, `trellis hook grade --client <client>`, on
  `UserPromptSubmit` (timeout 10 s) and `Stop` (timeout 45 s, the default 30 s wait plus
  15 s). Both end with the marker `# trellis:grade`, and each goes in a group of its own.
  Claude Code and Codex only. Part 3 adds Claude Code's `SubagentStart` and `SubagentStop`
  handlers ([a hook turn borrows its start's result](../architecture-view/1375-borrowed-turn-base.md)).
- **Scope.** Project scope adds `--workspace <checkout>`, the fallback for hook input without
  a `cwd`. Claude Code's user scope adds `--workspace "$CLAUDE_PROJECT_DIR"`, as the events
  hook does; Codex's user scope adds none.
- **`--fail-on`.** `--fail-on new` or `none` is accepted only with the grade hook. `new` is
  written into the command text, on both handlers, so the mode is part of the hook's state.
  Without `--fail-on`, install keeps the mode the installed grade handlers have (report mode
  when there are none), so a rerun and doctor see an installed `--fail-on new` hook as current.
  The installed mode is read from the command's words as `sh` splits them (`--fail-on new` or
  `--fail-on=new`), never by substring and never by running anything, and from the same
  snapshot of the file that the plan edits and apply rechecks, so a mode changed after the
  preview stops the run with `config_changed`.
- **Uninstall** removes every Trellis hook, by marker and event, and the containers they leave
  empty, as it removed the events hook. A group with handlers, fields or comments of its own
  keeps them.
- **Doctor** reports each handler by hook and event (absent, current or different) and each
  installed grade handler's own mode. A grade hook with only one of its two handlers is not clean, since it
  can't grade.
- **Doctor's daemon query.** [`events_hook_status`](../mcp-readonly-pilot-contract/1378-hook-status.md)
  keeps its closed `{workspace}` payload. Its reply adds `turnBaselines`, how many of #1375's
  turn baselines on that checkout are recorded and live (used within their 60-minute expiry), and
  `newestGradeAgeSec`, how many whole seconds ago a grade last found one of those baselines,
  or `null`. That is the last grade attempt, whatever its outcome: a grade that found its
  baseline and then reported "not checked" counts. Like the session counts, it records,
  expires and evicts nothing. Doctor shows "last grade attempt N s ago", "no grade attempted
  yet", "no turn recorded since the daemon started", or
  that the daemon isn't running.
