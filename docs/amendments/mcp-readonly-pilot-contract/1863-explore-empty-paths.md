# Amendment (#1863): Explore says when a section had no file to read

- **Issue:** [#1863](https://github.com/SquashMerge/trellis/issues/1863)
- **Owner ruling:** 2026-12-23, owner: a references answer over nothing no longer says `complete` ([#1856](1856-references-no-file.md)); #1863 applies it to the sections #1856 left out
- **Date:** 2026-12-23
- **Ratification:** proposed, for ratification under the supervisor's delegation
- **Amends:** [#1856 Explore](1856-references-no-file.md#explore), [#1744 structure rows and metadata](1744-explore-structure.md#rows-and-metadata)

## Sections that read the target's files

When `paths` leave out every file of the target, these sections are empty. Their labels are now
`partial`, with a `noFileSelected` warning that names the section and says that `paths` leave
out every file of the target:

- `source`;
- `declaration`, except for a workspace or an endpoint target;
- `rules` of a symbol target.

They claim no completeness, so there is no `note`. A file that was read and is empty gets no
warning, nor does a target that has no files.

Unchanged: a [prospective file](1744-explore-parity.md#prospective-files) outside `paths` still
gives an empty `rules` section with total 0, without a warning.

## An index without files

When the index has no files, every completeness in `meta.references` (`out`, `in` and `users`)
is `partial`, with or without `paths`, and its `note` is "The index has no files.", as
`trellis_references` says without filters. With `paths`, `trellis_references` names the filter
instead. The section's labels are `partial`, with a `noFileSelected` warning of the same text.
This covers `structure`, so without `paths` its workspace answer equals `trellis_references`
with `groupBy:"package"`.

This replaces #1856's sentence "Without `paths`, and for a target that has no files, an empty
relation is truly empty and stays `complete`" with: "In an index that has files, an empty
relation is truly empty without `paths`, and for a target that has no files, and stays
`complete`."
