# Amendment (#1603): a failed closure check is typed, and a failed request's cause is always logged

- **Issue:** [#1603](https://github.com/SquashMerge/trellis/issues/1603)
- **Owner ruling:** none yet. #1603 asks that a semantic import failure be typed and logged with its cause, never `index_failed: internal error` with nothing in the log.
- **Date:** 2026-12-08
- **Ratification:** proposed
- **Amends:** [T04 — One native queue and explicit requests](../../local-topology.md#t04--one-native-queue-and-explicit-requests) (**Failure causes (#445)**, **Diagnostics** and **Diagnostics classes**)

**Closure checks are typed.** Before a semantic import publishes, its staged join runs closure
checks on the rows it derived: every row has provenance and coverage, provenance derives from a
staged claim of its own document, coverage matches the requested sources and the captured
document hashes, and no claim gives two identical facts (declaration bindings, call bindings and
type relationships). A failed check is Trellis's own join contradicting itself, not the
producer's artifact, so its code stays `index_failed`. Its reason is now the check, from the
closed list, instead of `internal error`. For example, `index_failed: duplicate relationship
fact`. The checks the list holds are:

- `semantic row without provenance`, `semantic row without coverage`;
- `derived provenance without staged claim`, `proof on non-fact-bearing coverage`,
  `captured proof document hash mismatch`;
- `coverage count differs from the requested-language source count`, `duplicate coverage row`;
- `duplicate declaration binding fact`, `duplicate call binding fact`, `duplicate binding fact`,
  `duplicate relationship fact`.

A duplicate symbol key keeps `invalid_artifact: duplicate semantic symbol key`, as before. As for
every reason, the row never carries a path, a symbol or a count. The cause behind it names the
offending document and, for a duplicate fact, the fact; that cause reaches only the log line
below. Any other untyped failure is still `index_failed: internal error`.

**A failed request's cause is always logged.** The `index-phase request_failure=<cause>` line that
was opt-in is now written for every request that ends `failed`, whether or not
`TRELLIS_INDEX_DIAGNOSTICS=1` is set. It is one best-effort line on the process's stderr, a closed
stderr is ignored, and it changes no outcome. The phase markers stay opt-in. A daemon started by a
CLI or MCP client still discards its stderr; run `trellis daemon` with stderr kept to read the line.

This supersedes, for these two points, the rule that a request's other failures are `index_failed:
internal error` and the rule that the failure cause is written only under
`TRELLIS_INDEX_DIAGNOSTICS=1`.
