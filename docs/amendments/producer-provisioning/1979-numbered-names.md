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

**The rule.** Trellis doesn't use a made-up name to prove a target or to rule one out when:

- no document in the evidence defines it, because the file that does may not be part of the run;
- the evidence defines it at more than one place; or
- the evidence may come from several projects, and its only definition is in another document.

This covers every name that is made up or lies inside something with a made-up name, such as the
method `Box0:Box#open().`. Trellis recognizes them by a kind of name part that scip-typescript uses
only for object literal properties, unnamed types, and a type reference around an unnamed type
(`Partial:typeLiteral2:x.`). The names of ordinary classes, functions, methods and types have other
kinds of parts, so the rule doesn't touch them, whatever digits they contain.

**What happens to the use.** Its place is kept, without a target. Other evidence for the same place
that comes from scip-typescript loses its target too, because it would look like the only one.

- A call that Trellis measured is still listed, as unproven. A list of calls that contains it isn't
  `complete`: `unprovenSites` is among its `reasons`.
- Trellis has no place for some uses, such as the string in `box["open"]()`. Such a use counts as a
  gap of its file: the file's coverage is `partial`, with the use under `other`, and the list of
  other uses counts the file in `filesNotChecked`.
- A key such as the one in `{ open: 2 }` is a definition for scip-typescript, but a use for
  Trellis. The rule covers it like any other use.
- A relationship, such as `implements`, that involves such a name isn't recorded.

**What this costs.** Many of the flagged uses pointed at the right code, but Trellis can't tell
which. Counted in scip-typescript's output, before any import, on two public repositories with
several projects:

| | astro | Apollo Server |
|---|---|---|
| Uses that point into another file | 35,411 | 3,649 |
| of these, uses flagged in scip-typescript's output | 3,016 (8.5%) | 140 (3.8%) |
| property of an unnamed type | 2,488 | 131 |
| property of an object literal | 514 | 9 |
| method of an unnamed type | 14 | 0 |
| of the flagged uses, calls | 118 | 0 |

A further 623 and 253 uses have a made-up name that no document defines. They had no target before
either, but counted as pointing outside the checkout, which could rule a call out. Now they don't,
with one project or several.

**One project or several.** Trellis writes `"singleProject": true` in a batch's `generation` for a
scip-typescript run whose project has no `references`, not even to itself. The key is optional and
never `false`: a batch that says `false` is refused, and so is an `ownerPickup` batch with the key.
Evidence without it counts as coming from several projects: batches written before this change, and
every pickup, because an artifact doesn't say where it came from. A delta batch whose base doesn't
have the same value is refused, so a resident run on such a base runs in full.

`typescript.projectReferences` lists the root `tsconfig.json` too when it references itself.

**Files in several projects.** The first document is still the one that is kept
([#1511](../../semantic-evidence/producer-provisioning.md#project-settings)). The rule above looks
only at the documents that were kept.

**Report.** Each language in the import's report, and `coverage` in the run's reply, `run.json` and
`producer status`, carry `uncertainUses`: how many of scip-typescript's records of a use this rule
left without a target. Several records at one place each count, so it isn't a number of places. A
document that a delta takes over from its base counts as it did there. When Trellis settles an
unchanged file again after an edit without reading the artifact, that report counts the file as 0;
the run's saved `coverage` stays as it was.

**Existing indexes.** The index schema changes, so an older index is built again without the old
targets. Trellis then imports the full batch it kept under this rule, if that batch still matches
the source. It keeps no deltas and no pickups for this. Where the batch is missing or no longer
matches, the index reports `needsReimport` until new evidence is imported. `toolVersion` is **93**
(previously 92): the shape of the answers stays the same, but some calls lose a target they had.

**Limits.** Two problems with names that aren't made up remain: two packages with the same name and
version, and declarations that only one of the projects adds to a module. Both are in the
[known limitations](../../known-limitations.md#project-settings-a-producer-plan-does-not-read).
