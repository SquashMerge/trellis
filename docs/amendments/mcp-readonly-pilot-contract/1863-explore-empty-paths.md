# Amendment (#1863): Explore says when a section had no file to read

- **Issue:** [#1863](https://github.com/SquashMerge/trellis/issues/1863)
- **Owner ruling:** 2026-12-23, owner: a references answer over nothing no longer says `complete` ([#1856](1856-references-no-file.md)); #1863 applies it to the sections #1856 left out
- **Date:** 2026-12-23
- **Ratification:** ratified by the supervisor under the owner's delegation, 2026-12-24
- **Amends:** [#1856 Explore](1856-references-no-file.md#explore), [#1744 structure rows and metadata](1744-explore-structure.md#rows-and-metadata), [#1852 warnings are codes](1852-short-compact-answers.md#warnings-are-codes), [#1852 metadata](1852-short-compact-answers.md#metadata)

`toolVersion` is **87** (previously 86, #1880).

## Sections that read the target's files

When `paths` leave out every file of the target, these sections are empty. Their labels are now
`partial`, with a `noFileSelected` warning that names the section and says that `paths` leave
out every file of the target:

- `source`;
- `declaration`, except for a workspace or an endpoint target;
- `rules` of a symbol target.

They claim no completeness, so there is no `note`, and no `limits` in a compact answer. A file
that was read and is empty gets no warning, nor does a target that has no files.

Unchanged: a [prospective file](1744-explore-parity.md#prospective-files) outside `paths` still
gives an empty `rules` section with total 0, without a warning.

## Compact answers

Notes and messages are in full detail only (#1852). A compact answer has the code instead:

- `noFileSelected` when `paths` left a relation no file to search, or left one of the sections
  above no file of the target to read;
- `indexEmpty` when a relation had no file to search because the index has none, with or without
  `paths`: no filter is at fault there. Full detail says `noFileSelected`, with the message.

A completeness has the code in its `limits` too. With several sections, each section's own
`meta.labels.warnings` says which section a code belongs to; with one, the envelope's `warnings`
are that section's. So `meta.source` no longer has `contentHash:null` when `paths` left the file
out: its section's `noFileSelected` says it.

## An index without files

When the index has no files, every completeness in `meta.references` (`out`, `in` and `users`)
is `partial`, with or without `paths`, and its `note` is "The index has no files.", as
`trellis_references` says without filters. With `paths`, `trellis_references` names the filter
instead. The section's labels are `partial`, with a `noFileSelected` warning of the same text.
This covers `structure`: without `paths` and in full detail, its workspace completeness equals
that of `trellis_references` with `groupBy:"package"`.

This replaces #1856's sentence "Without `paths`, and for a target that has no files, an empty
relation is truly empty and stays `complete`" with: "In an index that has files, an empty
relation is truly empty without `paths`, and for a target that has no files, and stays
`complete`."
