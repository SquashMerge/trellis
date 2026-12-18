# Amendment (#1755): the failure summary keeps the last stdout lines

- **Issue:** [#1755](https://github.com/SquashMerge/trellis/issues/1755)
- **Owner ruling:** option A. Add a sibling `stdoutLines` to the producer failure summary, holding the last ten non-empty lines of the stdout tail, bounded as `stderrLines`, which is unchanged (owner, 2026-12-18, relayed by the supervisor on #1755).
- **Date:** 2026-12-18
- **Ratification:** Ratified by the owner on 2026-12-18
- **Amends:** [T09 — Semantic producer orchestration](../../local-topology.md#t09--semantic-producer-orchestration-21)

The failure summary (#967) is `{reason, exit, peakRssBytes, stderrLines, stdoutLines}`.
`stdoutLines` holds the last ten non-empty lines of the stdout tail, each cut to at most 512
bytes on a character boundary, as `stderrLines` does for stderr. It is `[]` when the stdout
tail has no non-empty line. `stderrLines` and every other member are unchanged, including the
`node_heap_exhausted` rule (#975), which applies to `stderrLines` only.

It is carried wherever the summary is: the reply, `run.json`, `lastRun` and the `--run`
record. The one-line `producer run failed: …` message on stderr is unchanged; the reply on
stdout carries the lines. A record written without `stdoutLines` reads it as `[]`.

Why: a build tool can report its failure only on stdout. A trusted scip-java Maven build prints
the compiler's error, such as `LAUNCHER_ARGS[@]: unbound variable` from scip-java's javac
wrapper under bash 3.2 (scip-code/scip-java#987), on Maven's stdout, so `stderrLines` was empty
and the summary hid the cause (#1755).
