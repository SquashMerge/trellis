# Amendment (#1979): names that scip-typescript makes up

- **Issue:** [#1979](https://github.com/SquashMerge/trellis/issues/1979)
- **Owner ruling:** none yet; the supervisor scheduled the fix for 0.3 on 2026-12-27, recorded on [#1979](https://github.com/SquashMerge/trellis/issues/1979)
- **Date:** 2026-12-27
- **Ratification:** proposed, pending the owner's approval
- **Amends:** [Project settings](../../semantic-evidence/producer-provisioning.md#project-settings), [Generated batches](../../semantic-evidence/contract-v1.md#generated-batches-21-amendment-owner-ruling-2026-10-30-21)

**The problem.** scip-typescript makes up a name for some code: a property of an object literal
(`Box0`, `Box1`) and an unnamed type (`typeLiteral2`). The number depends on the order in which it
reads the code. So one name can mean different code:

- in two projects of one run, because each project counts again from the start;
- in one project, when files import each other in a circle.

A call could then point at the wrong function, and the right function's callers would rule that call
out.

**The rule.** When a made-up name can't be tied to exactly one declaration, Trellis doesn't use it
to prove a target or to rule one out. That is the case when:

- the name is defined at more than one place; or
- the evidence may come from several projects, and the document that uses the name isn't the one
  that defines it.

This covers every name that is made up or lies inside something with a made-up name, such as the
method `Box0:Box#open().`. Trellis reads that from the parts of the name, not from its digits.

**What happens to the use.** It stays in the index, without a target. A call is still listed, as
unproven, so a list of calls that contains it isn't `complete`: `unprovenSites` is among its
`reasons`. If other evidence at the same
place names a target, that target is dropped too, because it would look like the only one. A
relationship, such as `implements`, that involves such a name isn't recorded.

**What this costs.** Many of the uses that lose their target pointed at the right code, but Trellis
can't tell which. Counted from scip-typescript's output on two public repositories with several
projects:

| | astro | Apollo Server |
|---|---|---|
| Uses that point into another file | 35,411 | 3,649 |
| of these, uses that lose their target | 3,016 (8.5%) | 140 (3.8%) |
| property of an unnamed type | 2,488 | 131 |
| property of an object literal | 514 | 9 |
| method of an unnamed type | 14 | 0 |
| of the uses that lose their target, calls | 118 | 0 |

A further 623 and 253 uses have a made-up name that no document defines. They had no target before
either, but counted as pointing outside the checkout, which could rule a call out. With several
projects they no longer do.

**One project or several.** A scip-typescript run whose project has no `references` writes
`"singleProject": true` in the batch's `generation`. The key is optional, and it is never `false`.
Evidence without it counts as coming from several projects: batches written before this change, and
every pickup, because an artifact doesn't say where it came from. An `ownerPickup` batch with the
key is refused. A resident run whose base batch doesn't have the same value runs in full.

**Files in several projects.** The first document is still the one that is kept
([#1511](../../semantic-evidence/producer-provisioning.md#project-settings)). The rule above looks
only at the documents that were kept.

**Report.** Each language in the import's report, and `coverage` in the run's reply, `run.json` and
`producer status`, carry `uncertainUses`: the number of uses that this rule left without a target.
Files that Trellis processed again after an edit, without a new run, count as 0.

**Existing indexes.** The index schema changes, so an older index is built again, and Trellis
imports the batches it kept under this rule. No producer has to run again. `toolVersion` is **93**
(previously 92): the shape of the answers stays the same, but some calls lose a target they had.

**Limits.** Two problems with names that aren't made up remain: two packages with the same name and
version, and declarations that only one of the projects adds to a module. Both are in the
[known limitations](../../known-limitations.md#project-settings-a-producer-plan-does-not-read).
