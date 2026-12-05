# Amendment (#1511): TypeScript runs report their coverage

- **Issue:** [#1511](https://github.com/SquashMerge/trellis/issues/1511)
- **Owner ruling:** follow TypeScript project references, and warn on low coverage (owner, 2026-12-03, recorded on [#1511](https://github.com/SquashMerge/trellis/issues/1511))
- **Date:** 2026-12-03
- **Ratification:** Ratified by the supervisor on 2026-12-04 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's 2026-12-03 #1511 ruling (follow project references; warn on low coverage), with project-local widening and the 25% threshold confirmed in review.
- **Amends:** [T09 — Semantic producer orchestration (#21)](../../local-topology.md#t09--semantic-producer-orchestration-21)

**Run record and reply.** An imported scip-typescript run records
`coverage: {documents, sources, warning}`, and the reply carries it. Both come from the
import's report for the producer's languages: `documents` counts the documents with evidence
(`complete` or `partial`), and `sources` counts those and the `failed` and `omitted` ones. The
report counts each document's settled assignment, so a delta's inherited documents count as its
base left them: an inherited exclusion is not covered. `warning` is `null`, or, when `documents` is
under a quarter of `sources`, a line that starts `low coverage:` and names the project config
and the references the run used. `coverage` is `null` for every other run, and a record without
it reads as `null`.

**Status and doctor.** `producer status` gives each producer a `coverage`: its newest imported
run's, or `null`. `producer doctor` gives each producer a `coverageWarning`: that run's
`warning`, read from the checkout's producer state without the daemon or the index, or `null`
when the state cannot be read.

**Why a quarter.** A project's own config may leave tests, fixtures and scripts out, so a
healthy project can cover well under all of its sources. The configurations the warning is for
(a config that lists only some files, a referenced project TypeScript could not load, or
sources outside every project) cover a few percent: a large private Angular project indexed 3
of about 1,800 before #1511.

**Artifacts that repeat a document.** A scip-typescript artifact, from a run or a pickup, that
names one document path more than once is no longer invalid: the batch keeps the first
document for each path, writes the kept bytes to `snapshot/index.scip` and names that file, as
the frozen-artifact rule (#624) does. Every other producer's artifact that repeats a path is
still invalid.
