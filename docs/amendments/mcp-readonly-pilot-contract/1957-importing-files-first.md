# Amendment (#1957): the files that use a target come first

- **Issue:** [#1957](https://github.com/SquashMerge/trellis/issues/1957)
- **Owner ruling:** the change goes into 0.3 (owner, 2026-12-26). The text below is pending the owner's approval
- **Date:** 2026-12-26
- **Ratification:** proposed, pending the owner's approval
- **Amends:** [#1584 admission and fit](1584-explore.md#admission-hints-and-fit), [#1672 compact rows](1672-slim-compact-rows.md#compact-rows), [#1852](1852-short-compact-answers.md#amendment-1852-short-compact-explore-answers-a-text-mode-page-and-calls-in-macros-and-closures), [#1852 metadata](1852-short-compact-answers.md#metadata)

Ask which files use a module, and the answer begins with what those files import themselves. In a large project that fills the first page, and nothing says that files are missing. So the short answer (`detail:"compact"`, the default) changes in two ways:

1. **It leaves out what the importing files use**, and says how many such rows it left out. `detail:"full"` still lists them.
2. **It says how many files use the target, and how many of them are still to come.** If some are, the answer is marked `truncated`.

A position in the list (`offset`) is only valid for the detail it came from, because the full list is longer. `detail:"full"` doesn't change.

## Details

For a compact `references` section:

- There are no `reference_module` or `reference_external_package` rows with `view:"in"`. `page.total` and the offsets count the other rows.
- `meta.references.in.fullDetailOnly` counts the rows left out, as `{modules, externalPackages}`. A kind without any isn't there, and neither is the field when nothing was left out.
- `meta.references.in.files` is `{total, omitted}`. `total` is the number of files with a `view:"in"` row, each counted once. `omitted` is how many of them have a row after this page. Both are written when they are zero. `total` counts the files that were found; `status` says whether that is all of them.
- When `omitted` isn't zero, the section has `truncated:true` and `truncationReason:"response_bytes"`. This alone doesn't make it `partial`, and a partial section keeps its warning codes. A page cut by the `--text-results` size, or by the size of the whole answer, is still `partial` too, as before.
- To go on, pass `page.nextOffset` as `offset` with the same `detail`. An offset from the other detail names another row, or fails with `range_too_large`.

This replaces, for these sections, #1852's sentence that rows, counts and totals are those of the full answer, #1672's that module and package rows are unchanged, and #1584's that a further page alone is not `truncated`.

`toolVersion` stays **90**, which no release has yet.
