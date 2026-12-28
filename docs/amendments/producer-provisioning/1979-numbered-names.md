# Amendment (#1979): names that scip-typescript makes up

- **Issue:** [#1979](https://github.com/SquashMerge/trellis/issues/1979)
- **Owner ruling:** "yes" to this text (owner, 2026-12-27)
- **Date:** 2026-12-27
- **Ratification:** ratified under the owner's ruling above, after both reviewers approved this text
- **Amends:** [Project settings](../../semantic-evidence/producer-provisioning.md#project-settings), [Coverage reasons (#520)](../../semantic-evidence/contract-v1.md#coverage-reasons-520), [the header of the other uses (#1966)](../mcp-readonly-pilot-contract/1966-uses-in-callers.md#the-header), [Searched documents and gaps (#1688)](../mcp-readonly-pilot-contract/1688-reference-completeness.md#searched-documents-and-gaps)

**The problem.** scip-typescript makes up a name for some code: a property of an object literal
(`Box0`, `Box1`) and an unnamed type (`typeLiteral2`). The number depends on the order in which it
reads the code. So one name can mean different code:

- in two projects of one run, because each project counts again from the start;
- in one project, when files import each other in a circle.

Sometimes only one of the two has a definition record, and nothing in the evidence shows that the
other is missing. That happens, for example, when scip-typescript stops in the middle of a file. A
call could then point at the wrong function, and the right function's callers would rule that call
out.

**The rule.** Trellis doesn't use a made-up name to prove a target or to rule one out. It makes no
difference how many projects the run has, or how many definition records the name has.

Trellis recognizes such a name by a part that SCIP calls `Meta`. scip-typescript uses it for
numbered properties of object literals, for unnamed types, and for a type reference around an
unnamed type (`Partial:typeLiteral2:x.`). A name inside one of these counts too, such as the method
`Box0:Box#open().`. The names of ordinary classes, functions, methods and types don't have this
part, so the rule doesn't touch them, whatever digits they contain.

*Amended by [#1995: names in several files](1995-names-in-several-files.md): an ordinary name follows this rule too if Trellis dropped a definition of it, or if several files define it and only some have a measured declaration that fits.*

**What happens to the use.** What Trellis measured there is kept. If scip-typescript uses another
name at the same place, Trellis doesn't use that one either, because it would look like the only
answer. A target that is proved in another way still counts.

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
- **A shorthand** such as `{ cache }` defines a property and reads the variable `cache`. The
  property's made-up name is only defined there, not used, so the variable keeps its target.
- **A relationship**, such as `implements`, isn't recorded if one of its two names is made up.

**What this costs.** Most of these names pointed at the right code, but Trellis can't tell which.
The calls below had a target in the checkout before this rule. Now they have none, and where a list
shows them, they are unproven.

| | Calls that lose their target | Calls with a target in the checkout before |
|---|---|---|
| got | 460 (5.8%) | 7,908 |
| hono | 17 (0.1%) | 13,456 |
| express | 0 | 1,592 |

All of them call a member of an unnamed type, such as `size` in
`type Shape = { area: { size(): number } }`. In got, 410 of the 460 go to three members. The code
`const api = { get() {…} }; api.get()` loses nothing. Of the uses that aren't calls, 1,958 in got and
246 in hono lose their target. 26 of got's 182 files and 13 of hono's 429 have a gap through this
rule.

These are public repositories, imported on 2026-12-27 without their installed packages. got had a
simpler `tsconfig.json` and one test file less. The files with a gap were counted from
scip-typescript's output.

**Files in several projects.** The first document is still the one that is kept
([#1511](../../semantic-evidence/producer-provisioning.md#project-settings)).

**Report.** The import's report has `uncertainUses` for each language. `coverage` in the run's reply,
`run.json` and `producer status` has the sum. It counts scip-typescript's records that use a made-up
name:

- Different records at one place each count, so it isn't a number of places. Identical records count
  once.
- A record that only defines such a name doesn't count, nor does one that the import dropped.
- A use counts even if it had no target before this rule.
- A file that a delta copies keeps the count stored with its evidence. A file whose records are read
  again is counted again.
- A file that is settled again without reading its records counts as 0 in that report.

A later delta or edit doesn't change the `coverage` that a run saved.

**Existing indexes.** The index schema is now 66, so an older index is built again, without the old
targets. Trellis then imports the full batch it kept, if that batch still matches the source. After
a delta, that is the full batch the delta was based on. Pickups aren't kept for this. If the batch
is missing or no longer matches, the index reports `needsReimport` until new evidence is imported.
`toolVersion` is **93** (previously 92): the MCP answers about calls and references keep their shape,
but some calls lose a target they had.

**Limits.** Two problems with names that aren't made up remain: two packages with the same name and
version, and declarations that only one of the projects adds to a module. Both are in the
[known limitations](../../known-limitations.md#project-settings-a-producer-plan-does-not-read).
