# Amendment (#1881): a binding in the seed's closures counts

- **Issue:** [#1881](https://github.com/SquashMerge/trellis/issues/1881)
- **Owner ruling:** follows the owner's decision that the call graph goes through closures ([#1855](https://github.com/SquashMerge/trellis/issues/1855), "Decided")
- **Date:** 2026-12-24
- **Ratification:** ratified by the supervisor under the owner's delegation, 2026-12-24
- **Amends:** [Participants, expansion and incidental calls (#522)](../../sequence-slice-contract.md#participants-expansion-and-incidental-calls-522)

One fresh selected binding is enough to use semantic evidence, as in #522. A binding of a call
in a closure counts too when the seed is that closure's nearest named function, as #1855 defines
it, or, for a closure as the seed, when the closure is nested in it with no named function
between. The bindings of a named function written in the seed don't count. When none is fresh,
a stale binding in such a closure also gives the stale reason.

The seed's own calls without a fresh binding keep their `stale` or `missingEvidence`
boundaries. A seed with no measured calls of its own still reports `tier=semantic`.
