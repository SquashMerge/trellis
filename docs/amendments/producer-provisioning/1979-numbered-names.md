# Amendment (#1979): names that scip-typescript makes up

- **Issue:** [#1979](https://github.com/SquashMerge/trellis/issues/1979)
- **Owner ruling:** none yet; the supervisor scheduled the fix for 0.3 on 2026-12-27, recorded on [#1979](https://github.com/SquashMerge/trellis/issues/1979)
- **Date:** 2026-12-27
- **Ratification:** proposed, pending the owner's approval
- **Amends:** [Project settings](../../semantic-evidence/producer-provisioning.md#project-settings), [Generated batches](../../semantic-evidence/contract-v1.md#generated-batches-21-amendment-owner-ruling-2026-10-30-21), [Coverage reasons (#520)](../../semantic-evidence/contract-v1.md#coverage-reasons-520), [the header of the other uses (#1966)](../mcp-readonly-pilot-contract/1966-uses-in-callers.md#the-header), [Searched documents and gaps (#1688)](../mcp-readonly-pilot-contract/1688-reference-completeness.md#searched-documents-and-gaps)

**The problem.** scip-typescript makes up a name for some code: a property of an object literal
(`Box0`, `Box1`) and an unnamed type (`typeLiteral2`). The number depends on the order in which it
reads the code. So one name can mean different code:

- in two projects of one run, because each project counts again from the start;
- in one project, when files import each other in a circle.

A call could then point at the wrong function, and the right function's callers would rule that call
out.

**The rule.** Trellis doesn't use a made-up name to prove a target or to rule one out when:

- the evidence has no definition record for it, because the file that defines it may not be part of
  the run;
- the evidence has more than one definition record for it; or
- the evidence may come from several projects, and the only definition record is in another file.

Trellis recognizes such a name by a part that SCIP calls `Meta`. scip-typescript uses it for
numbered properties of object literals, for unnamed types, and for a type reference around an
unnamed type (`Partial:typeLiteral2:x.`). A name inside one of these counts too, such as the method
`Box0:Box#open().`. The names of ordinary classes, functions, methods and types don't have this
part, so the rule doesn't touch them, whatever digits they contain.

**What happens to the use.** What Trellis measured there is kept, without a target. Everything else
scip-typescript says about the same place loses its target too, because it would look like the only
answer. A link that is proved in another way still counts.

- **A call that Trellis measured** stays unproven if its target depended on such a name. It counts
  in `unprovenSites`, so a list of calls that contains it isn't `complete`.
- **A use that Trellis didn't measure**, such as the string in `box["open"]()`, has no place in the
  index. It counts as a gap of its file, in three answers:
  - the file's coverage is `partial`, and the use counts under `other`
    ([#520](../../semantic-evidence/contract-v1.md#coverage-reasons-520));
  - the other uses in a list of callers count the file in `filesNotChecked`
    ([#1966](../mcp-readonly-pilot-contract/1966-uses-in-callers.md#the-header));
  - a file-level reference answer that searches the file counts it as a gap document, even if
    Trellis measured all its own references. If this is the file's only gap, the cause is `other`,
    with a sample at line 1. Otherwise the file keeps the cause it has, such as `syntaxError`
    ([#1688](../mcp-readonly-pilot-contract/1688-reference-completeness.md#searched-documents-and-gaps)).
- **A key** such as the one in `{ open: 2 }` is a definition for scip-typescript, but a use for
  Trellis. The rule covers it like any other use.
- **A relationship**, such as `implements`, isn't recorded if one of its two names is uncertain.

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

A further 623 and 253 records use a made-up name that has no definition record. An import could take
such a name for code outside the checkout, and so rule a call out. Now it doesn't, with one project
or several.

**One project or several.** Trellis writes `"singleProject": true` in a batch's `generation` for a
scip-typescript run whose project has no `references`, not even to itself. The key is optional. A
batch that says `false` is refused, and so is an `ownerPickup` batch with the key. Without the key,
the evidence counts as coming from several projects. That is so for batches written before this
change, and for every pickup, because an artifact doesn't say where it came from. A delta batch must
say the same as its base, or it is refused. A resident run whose base says something else runs in
full.

`typescript.projectReferences` lists the root `tsconfig.json` too when it references itself.

**Files in several projects.** The first document is still the one that is kept
([#1511](../../semantic-evidence/producer-provisioning.md#project-settings)). The rule above looks
only at the documents that were kept.

**Report.** The import's report has `uncertainUses` for each language. `coverage` in the run's reply,
`run.json` and `producer status` has the sum. It counts scip-typescript's records of a use that this
rule covers:

- Several records at one place each count, so it isn't a number of places.
- A record counts even if it had no target before this rule.
- A file that a delta takes over from its base counts as it did there. A file whose records are read
  again is counted again.
- A file that is settled again without reading its records counts as 0 in that report.

A later delta or edit doesn't change the `coverage` that a run saved.

**Existing indexes.** The index schema is now 66, so an older index is built again, without the old
targets. Trellis then imports the full batch it kept, if that batch still matches the source. After
a delta, that is the full batch the delta was based on. Pickups aren't kept for this. If the batch
is missing or no longer matches, the index reports `needsReimport` until new evidence is imported.
`toolVersion` is **93** (previously 92): the shape of the answers stays the same, but some calls lose
a target they had.

**Limits.** Two problems with names that aren't made up remain: two packages with the same name and
version, and declarations that only one of the projects adds to a module. Both are in the
[known limitations](../../known-limitations.md#project-settings-a-producer-plan-does-not-read).
