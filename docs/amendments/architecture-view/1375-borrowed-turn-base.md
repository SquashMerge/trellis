# Amendment (#1375): a hook turn borrows its start's result

- **Issue:** [#1375](https://github.com/SquashMerge/trellis/issues/1375)
- **Owner ruling:** the #1375 design note, approved by the owner on 2026-12-04, §3.4 and recommendations 3, 4 and 6: a turn baseline borrows the turn start's result from the Architecture owner rather than holding its revision, which leaves the index's retention and the #1373 ruling unchanged; a cap of 4 borrowed results across the daemon once a result's resident size is measured; and Claude Code's `SubagentStart`/`SubagentStop` grade a subagent's own turn. This is part 3 of 3.
- **Date:** 2026-12-04
- **Ratification:** Ratified by the supervisor on 2026-12-05 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's 2026-12-04 approval of the #1375 design note (Q3 borrowed turn-start result in part 3, Q4 cap, Q6 subagents), with the generation guard confirmed in Prime's source review.
- **Amends:** [One computation per revision (#556)](../../architecture-view.md#one-computation-per-revision-556), [Protocol, negotiation and transport](../../mcp-readonly-pilot-contract.md#protocol-negotiation-and-transport)

[Part 1](../mcp-readonly-pilot-contract/1375-turn-grading-hook.md) kept only the turn start's
pin, so a turn longer than the 15-minute retention of a superseded revision ended
`baseline_released`. A rules diff needs the base's result, not its revision, so a baseline now
keeps the result itself.

- **The borrow.** At begin, once the checkout has settled, the daemon asks the Architecture
  owner for the head's result under the current rules file, as a read does, and waits for it on
  the owner's signal until 250 ms before begin's deadline. In the usual case the owner has
  already built it (it builds every head), and borrowing is free. The baseline holds the
  result's `Arc`, so the result outlives the owner's eviction: "Eviction releases a result when
  no reader or in-flight computation still borrows it", and a live turn baseline is such a
  borrower. A result is released when its baseline goes: the key's next begin, the 60-minute
  idle expiry, the 32-baseline eviction or a daemon restart. Nothing is written, and the index's
  retention is unchanged (#1373 ruling, Decision 0006 §1). Without a rules file, or when the
  owner has no such result by then, the baseline keeps the pin only, as in part 1.
- **The cap.** At most 4 distinct results are borrowed across the daemon. Baselines at the same
  result share it and count once. A begin that would borrow a fifth keeps the pin only.
  Measured on a copy of the Trellis checkout (2,072 files), keeping one borrowed result after the
  owner evicted it held 8.4 to 8.6 MiB of heap. The cap keeps that to about 35 MiB there,
  where the 32-baseline cap alone would allow about 270 MiB, and more on a larger checkout.
- **Grade.** When the baseline borrowed a result evaluated under the current rules file's hash,
  grade diffs that result with the admitted head's, `rules check` evaluating each as #1373 does,
  and waits for the owner only for the head. Evaluating a core reads no index, so the turn
  start's revision need not be retained, and it is never selected. Otherwise grade takes
  part 1's pin route, which needs the start retained: after a rules edit, grade evaluates both
  revisions under the current file while the start is retained, and is `rules_changed` once it
  is released. A new index generation during the turn is still `baseline_released`, whatever
  the rules file did: grade compares the generation once settled, and again, before either
  route evaluates or falls back, with the head the diff's own read admits, since an in-place
  rebuild can replace it while grade waits for the owner.
- **Begin's reply** adds `borrowed`, whether the baseline kept the start's result:
  `{outcome:"recorded", indexGeneration, indexRevision, borrowed}`.
- **Subagents.** `trellis hook grade --client claude` also handles Claude Code's
  `SubagentStart` (a begin) and `SubagentStop` (a grade). Their input must carry an `agent_id`,
  and they are `invalid_input` from any other client: only Claude Code's subagent hooks are
  documented to carry it. A subagent's turn is keyed by its `agent_id`, unique to each
  subagent, and carries no turn ID, since the parent's `prompt_id` can change while a background
  subagent runs. Its report goes to the subagent: Claude Code's
  `{"hookSpecificOutput":{"hookEventName":"SubagentStop","additionalContext":TEXT}}`, or the
  block of `--fail-on new`. Install adds the two handlers for Claude Code beside the grade
  hook's others, `SubagentStart` with timeout 10 s and `SubagentStop` with 45 s.
- **Subagent limits.** The checkout is the one the hook input's `cwd` names, as for the main
  agent. Claude Code documents that "a subagent starts in the main conversation's current
  working directory", and does not document that a subagent's hooks report the worktree of a
  subagent with `isolation: worktree`. Such a subagent is graded in whatever checkout its hooks
  report: when its start and stop name different checkouts, the stop is `no_baseline`; when both
  name the main checkout, the grade covers the main checkout, not the subagent's worktree.
  Subagents that share a checkout, or with the main agent, can't be told apart: each one's grade
  covers every edit made in that checkout while it ran.

This supersedes part 1's "a turn longer than the 15-minute retention … ends
`baseline_released`" and "`SubagentStart`/`SubagentStop` are part 3", and part 1's reply
shape for begin. Part 2's grade hook has the two more handlers for Claude Code.
