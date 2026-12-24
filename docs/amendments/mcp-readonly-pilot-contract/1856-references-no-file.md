# Amendment (#1856): a references answer that selected no file isn't complete

- **Issue:** [#1856](https://github.com/SquashMerge/trellis/issues/1856)
- **Owner ruling:** 2026-12-23, owner: fix this in 0.3, so that a references answer over nothing no longer says `complete`
- **Date:** 2026-12-23
- **Ratification:** ratified 2026-12-23 by the supervisor, under the owner's delegation
- **Amends:** [#1688 The summary](1688-reference-completeness.md#the-summary), [#1688 Labels](1688-reference-completeness.md#labels)

`toolVersion` is **84** (previously 80).

`trellis_references` answered `complete` when `paths`, `prefix` and `app` together selected no
indexed file: "All 0 reference sites in scope are proved". A mistyped directory, or a file
given as `prefix`, read as proof that nothing is referenced.

When a `trellis_references` answer searches no document, in every `groupBy` mode:

- `completeness.status` is `partial`, although `unprovenSites` and `gapDocuments` are 0, and
  so the envelope's `partial` is true;
- `completeness.note` says that no indexed file matches the filters, and that `prefix` is a
  directory;
- `warnings` has the new code `noFileSelected`, with the same message and null provenance,
  before `syntaxOnly`.

A selected file that was searched and has no references is still `complete`. Explore's
references headers and observed users are unchanged: their target is resolved before their
relation is read, and an inbound relation into no file is empty by #1688.

The full output schema of `trellis_references` adds the warning code. Its inputs, its
description and the index are unchanged.
