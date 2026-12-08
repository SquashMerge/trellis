# Amendment (#1603): a failed closure check is typed, and a classified failure's cause is always logged

- **Issue:** [#1603](https://github.com/SquashMerge/trellis/issues/1603)
- **Owner ruling:** none; supervisor ruling on #1603 (2026-12-08). #1603 asks that a semantic import failure be typed and logged with its cause, never `index_failed: internal error` with nothing in the log.
- **Date:** 2026-12-08
- **Ratification:** Ratified by the supervisor on 2026-12-08 under the owner's amendment-ratification delegation (2026-11-08): it applies T00's existing rule that failures are typed, never partial, to the closure checks and to request failure logging. Text signed off by Prime at 231f2284 and unchanged at 2171cc4d (PR #1608)
- **Amends:** [T04 — One native queue and explicit requests](../../local-topology.md#t04--one-native-queue-and-explicit-requests) (**Failure causes (#445)**, **Diagnostics** and **Diagnostics classes**)

**Closure checks are typed.** Before a semantic import publishes, its staged join runs closure
checks on the rows it derived. The catch-up continuation runs the same checks when it rejoins a
retained batch. They check that:

- every row has provenance and coverage;
- provenance derives from a staged claim of its own document;
- coverage covers exactly the selected, requested sources once each and matches the captured
  document hashes;
- no claim gives two identical facts (declaration bindings, call bindings and type relationships).

A failed check means Trellis's own join contradicted itself. The producer's artifact is not at
fault, so the code stays `index_failed`. Its reason is now the check, from the closed list,
instead of `internal error`; for example, `index_failed: duplicate relationship fact`. The
checks the list holds are:

- `semantic row without provenance` and `semantic row without coverage`;
- `derived provenance without staged claim`, `proof on non-fact-bearing coverage` and
  `captured proof document hash mismatch`;
- `coverage count differs from the requested-language source count`, `coverage on an unselected
  document` and `duplicate coverage row`;
- `duplicate declaration binding fact`, `duplicate call binding fact`, `duplicate binding fact`
  and `duplicate relationship fact`.

A duplicate symbol key keeps `invalid_artifact: duplicate semantic symbol key`, as before.

**What a closure failure stores, and what it logs.** The error a failed check returns holds
only `index_failed: <check>`. So the stored outcome never carries a path, a symbol, a fact or a
count. That covers the request row of an explicit import and the `failed` coverage diagnostic
a catch-up continuation settles (`selected raw capture unavailable: index_failed: <check>`).
The failing check writes one best-effort line to stderr instead, whether or not
`TRELLIS_INDEX_DIAGNOSTICS=1` is set:
`index-phase closure_failure=<check> at=<language> document <path>[: <fact>]`. What `at` can
name depends on the check:

- **The three duplicate-fact checks** name the document and the first duplicated fact (its
  stored JSON, cut to 512 bytes). This holds in both the staged and the continuation closure.
- **The continuation's per-document checks and its coverage checks** name the document.
- **The staged closure's whole-stage checks** name nothing beyond the check. These are the
  checks for a row without provenance, a provenance row without a staged claim, a proof on
  non-fact-bearing coverage, a captured proof hash mismatch, the coverage count and duplicate
  coverage. The same is true of the continuation's check for a semantic row without coverage.

**A classified failure's cause is always logged.** The `index-phase request_failure=<cause>`
line was opt-in. It is now written whenever an executing request fails with a cause that is
classified into its code and reason: every failed code except `revision_conflict`. It is
written whether or not `TRELLIS_INDEX_DIAGNOSTICS=1` is set. It is one best-effort line on the
process's stderr, a closed stderr is ignored, and it changes no outcome. Outside this rule, and
unchanged:

- `revision_conflict`, which has no further cause;
- the `root_changed` settlement of the requests a replaced or lost root leaves;
- the `recovery_blocked` settlement of the requests queued behind a failed startup recovery;
- the phase markers, which stay opt-in.

A daemon that a CLI or MCP client starts still discards its stderr. Run `trellis daemon` with
stderr kept to read these lines.

This supersedes two rules, for the cases above: that a request's other failures are
`index_failed: internal error`, and that the failure cause is written only under
`TRELLIS_INDEX_DIAGNOSTICS=1`.
