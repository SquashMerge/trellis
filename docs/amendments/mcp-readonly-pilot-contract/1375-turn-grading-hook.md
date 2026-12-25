# Amendment (#1375): grade each agent turn through a client hook

- **Issue:** [#1375](https://github.com/SquashMerge/trellis/issues/1375)
- **Owner ruling:** the design note's recommendations are approved as "a good starting point; we'll see how it works after we build and test it" (owner, 2026-12-04, on [#1375](https://github.com/SquashMerge/trellis/issues/1375)): a `trellis hook grade` command run from the prompt and stop hooks, a turn baseline in daemon memory keyed by session, agent and checkout and matched by turn ID, silence unless the turn added or fixed a deviation, a bounded wait that never fails the turn, and Claude Code and Codex in v1. This is part 1 of 3: the pin-only baseline.
- **Date:** 2026-12-04
- **Ratification:** Ratified by the supervisor on 2026-12-05 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's 2026-12-04 approval of the #1375 design note (all 13 recommendations, part 1 of 3), with the review-time refinements (ticketed baselines, a per-turn digest set, one shared cutoff) confirmed in Prime2's source review.
- **Amends:** [Protocol, negotiation and transport](../../mcp-readonly-pilot-contract.md#protocol-negotiation-and-transport)

An agent that crosses a layer boundary otherwise finds out only if it calls
`trellis_rules_check`, or later from a reviewer or CI. This adds a CLI command that a client's
hooks run at the start and the end of each agent turn. At the end it reports only what the turn
changed: new deviations with their file pair and reference, and fixed deviations. It reports
nothing when nothing changed. It adds no MCP tool and changes no `toolVersion`; #1373's
`trellis_rules_diff` and `trellis rules diff` are unchanged.

- **Command.** `trellis hook grade --client claude|codex [--workspace <path>] [--fail-on
  none|new] [--wait-secs <n>]` reads the client hook's JSON input from stdin and branches on
  its `hook_event_name`. `UserPromptSubmit` is **begin**: it records the turn's baseline and
  prints nothing, whatever happens. `Stop` is **grade**: it diffs the baseline with the settled
  head and prints the client's hook JSON, or nothing. Any other event is `invalid_input`. The
  command exits 0 in every case, and the documented hooks append `|| true`.
- **Input.** At most 1 MiB of JSON, an object: a Stop input carries the agent's whole last
  message. It reads `session_id` and `hook_event_name` (required), `prompt_id` (Claude Code)
  or `turn_id` (Codex), `agent_id`, `cwd` and `stop_hook_active`; other fields are ignored.
  Each ID is 1 to 128 bytes of printable ASCII, as an events hook's session ID; `cwd` is an
  absolute path of at most 4096 bytes; `stop_hook_active` is a boolean. A null optional field is
  absent. Anything else is `invalid_input`.
- **Checkout.** The nearest Git checkout of the input's `cwd`, so a session that entered a
  worktree is graded there; `--workspace` only when the input has no `cwd`, and the working
  directory's checkout when neither is given.
- **The turn.** A turn starts when the user's prompt is submitted: begin records the settled
  head then, with the turn ID when the input has one. Grade accepts the baseline only for the
  same turn ID (both absent counts as the same), so a prompt hook that failed or timed out
  gives `no_baseline` rather than grading two turns at once. A begin that reaches the daemon
  operation drops its key's previous baseline first, so if it then does not record (the
  checkout did not settle, or its deadline passed) the key has none, even for turns without
  IDs; of two overlapping begins for one key, only the later records. A begin records only
  before its deadline, checked when it commits: a baseline is never taken after the client
  stopped waiting. (A begin whose request never reached the daemon cannot clear anything: with
  turn IDs, grade still refuses the previous turn's baseline; without them it cannot tell.) A continuation a stop hook caused fires no prompt and is
  graded against the same baseline.
- **Baselines.** In daemon memory only, beside #1463's hook sessions and with their bounds:
  keyed by client session ID, agent ID (empty for the main agent) and checkout; a baseline
  expires 60 minutes after it was last used, and the daemon's lifecycle owner drops it at that
  deadline, with no thread of its own; the daemon keeps at most 32, and recording another evicts
  the one used least recently; a daemon restart loses them all. A baseline holds the turn's
  index pin, its rules file's content hash, and the digests of the results reported this turn
  (at most 16). Each begin has a ticket: a grade commits its report to the baseline it read only
  while that begin is still the key's latest, so a grade still running when the next turn began
  reports as it would but never adds to the next turn's history. It never keeps the daemon or a checkout alive and holds no revision: the index's
  retention is unchanged (#1373 ruling, Decision 0006 §1).
- **Settling.** Unlike #1463's poll, both phases activate the checkout as a CLI read does
  (#842). They then wait, on the runtime's state signal and never by polling, until startup
  reconciliation has committed and the watcher holds no hint and the FIFO no work: the head then
  captures the disk. Semantic catch-up and the Architecture owner are not waited for here. Grade
  then waits for the owner on its signal, as a CLI architecture read does, and runs #1373's diff
  from the baseline's pin to the admitted head under the current rules file. Semantic evidence
  still catching up is the diff's `unconfirmed`, never new or fixed. When nothing was published
  during the turn the diff is empty and is not computed.
- **Bounds.** The command never starts the daemon. One deadline covers its connect, request
  and reply: a single non-blocking connect, and nothing is sent once the deadline has passed.
  Begin's bound is 2 s. Grade's is `--wait-secs`, 30 by default and 1 to 120. The daemon works
  within that bound less 250 ms (a quarter of it, if less) for its reply. Its waits for the
  owner, for the base's result and then the head's, share one cutoff 1 s before its own
  deadline, so together they leave the diff that time to run. (The same single cutoff now
  bounds a CLI `rules diff`'s two waits.)
- **Output.** Nothing when the turn added and fixed no deviation, including when its changes
  are only `unconfirmed` or only in `exceptions`, and for `rules_not_found`. Otherwise a report
  of at most 4 KiB: a headline with the counts and both revisions, one line per new and then
  fixed row (at most 20, then "and N more" from the counts), a count of unconfirmed changes when
  there are any, and, when the turn added a deviation, what to do. A row names its rule, its
  source path and layer, its destination by kind (a module path and layer, `package <name>`, an
  endpoint's method and path, or "in no layer" for `$unassigned`) and its first sample site and
  spelling. Unlike #1463's sentences, the report carries checkout paths, layer and rule names
  and spellings, as MCP answers already do: they are untrusted repository content (T00), so
  control characters are removed, a backtick becomes `'`, a spelling is cut to 120 bytes and any
  other string to 200, and each is quoted in backticks.

  *Amended by [#1744: usage text for Explore, search and show](1744-usage-text.md): the report's last line names no tool that is gone.*
- **Envelopes.** By client and case:

  | Case | Claude Code `Stop` | Codex `Stop` |
  |---|---|---|
  | New deviations, report mode | `{"hookSpecificOutput":{"hookEventName":"Stop","additionalContext":TEXT}}` | `{"decision":"block","reason":TEXT}` |
  | `--fail-on new` and new deviations | `{"decision":"block","reason":TEXT}` | the same |
  | Only fixed deviations | `{"systemMessage":TEXT}`, for the user only | the same |
  | Not checked | `{"systemMessage":"Trellis: architecture not checked this turn (<why>)."}` | the same |
  | Nothing changed | no output | no output |

- **Repeats and `--fail-on`.** Grade stores the digest of each reported result's `new` and
  `fixed` identities in the baseline. A result already reported this turn, even after another
  came between (A, B, then A again), is a repeat: it prints nothing in report mode, and with
  `--fail-on new` and new deviations it lets the turn stop with the user-only `Trellis: N new
  architecture deviations remain this turn.` A result not seen this turn is reported, or
  blocks. After 16 distinct results in one turn, every result is a repeat. So each distinct
  result reaches the agent at most once a turn, and Trellis continues one turn at most 16
  times. That is Trellis's own bound, not Claude Code's: Claude Code ends a turn after 8
  consecutive stop-hook continuations by default, a count that tool calls reset, so it may end
  a turn before Trellis's bound is reached. Codex documents no such cap, so for Codex the 16
  is the bound. `--fail-on new` blocks
  only on `counts.new > 0`; `unconfirmed`, `fixed`, `exceptions` and every "not checked"
  outcome never block. It blocks through the JSON decision, never exit 2.
- **Not checked.** Each is a user-only `systemMessage`, never sent to the model and never a
  failure, with these reasons: `daemon_unavailable` (no daemon, or a refused or full connect;
  nothing sent), `timeout` and `outcome_unknown` (the deadline passed before or after the
  request may have been delivered, or the daemon's own deadline passed in the diff),
  `catching_up` (the checkout did not settle in time), `building` (the owner was still building
  at the deadline), `index_not_ready` (no published head), `no_baseline` (no begin for this
  turn: no prompt hook, a restart, an expired or evicted baseline, or another turn ID),
  `baseline_released` (the turn's start revision was released, or the index generation
  changed), `rules_changed` (that, after the rules file changed this turn), `invalid_rules`
  (shown with the rules file's location), `invalid_input`, and `failed` (any other typed daemon
  failure, shown with its code). `rules_not_found` prints nothing. A hidden `--format json`
  prints `{outcome, reason?, detail?, report?, output}`, where `outcome` is `recorded` (begin),
  `checked` or `not_checked` and `output` is what the hook would print.
- **Daemon protocol.** The CLI sends `hook_turn` with `{workspace, args}`, where `args` is the
  closed `{phase, session, turn, agent, waitMs}`: `phase` is `begin` or `grade`, `turn` and
  `agent` are IDs or null, and `waitMs` is the client's bound, 1 to 120,000. The daemon resolves
  and activates the workspace as a CLI read does (the marker published, the session attached
  for the request). The reply is `{outcome:"recorded", indexGeneration, indexRevision}` for
  begin, `{outcome:"checked", report}` for grade, with `report` null when nothing changed and
  otherwise `{indexRevision, baseRevision, counts:{new,fixed,unconfirmed}, new, fixed, repeat}`,
  or `{outcome:"not_checked", reason, detail?}`. Invalid arguments are `invalid_request`.
- **Read-only.** The operation itself writes neither the index nor any file, starts or approves
  no producer, and enqueues no work; its only state is the in-memory baseline. The activation
  it shares with every CLI read has that read's effects: the checkout's marker is published,
  and an inactive checkout starts its startup reconciliation, first index and watcher.
- **Limits.** The hook cannot tell who wrote what: an edit the user makes in an editor during
  the turn is charged to the turn. A rename is a fixed deviation under the old path and a new
  one under the new path (#1373). Entering a worktree mid-turn moves the grade to a checkout
  with no baseline (`no_baseline`). A turn longer than the 15-minute retention of a superseded
  revision ends `baseline_released`; part 3 of #1375 keeps the turn start's rules result
  instead. Subagents in the same checkout are covered by the main agent's `Stop`;
  `SubagentStart`/`SubagentStop` are part 3. Part 3: [a hook turn borrows its start's
  result](../architecture-view/1375-borrowed-turn-base.md), which supersedes both sentences.
- **Install.** `trellis install --hooks grade` registers the two handlers; see
  [install writes the grade hook](../local-topology/1375-grade-hook-install.md). The
  [quickstart](../../quickstart.md#grade-each-turn) also documents them by hand.
