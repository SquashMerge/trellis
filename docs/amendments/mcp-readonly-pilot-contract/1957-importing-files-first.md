# Amendment (#1957): files that use a target, and how many are missing

- **Issue:** [#1957](https://github.com/SquashMerge/trellis/issues/1957)
- **Owner ruling:** the change goes into 0.3 (owner, 2026-12-26). The text below is pending the owner's approval
- **Date:** 2026-12-26
- **Ratification:** proposed, pending the owner's approval
- **Amends:** [#1584 admission and fit](1584-explore.md#admission-hints-and-fit), [#1672 compact rows](1672-slim-compact-rows.md#compact-rows), [#1852](1852-short-compact-answers.md#amendment-1852-short-compact-explore-answers-a-text-mode-page-and-calls-in-macros-and-closures), [#1852 metadata](1852-short-compact-answers.md#metadata)

Ask which files use a module, and before the first file that uses it, the answer lists rows that describe the modules and packages involved. In a large project those rows fill the first page, and nothing says that files are missing. So the short answer (`detail:"compact"`, the default) changes in two ways:

1. **It leaves those rows out**, and says how many there were. `detail:"full"` still lists them.
2. **It says how many files use the module, and how many of them have more to come on later pages.** If any do, the answer is marked `truncated`.

`detail:"full"` doesn't change. You can switch between the two in the middle of a list: a position (`offset`) means the same place in both.

## Details

For a compact `references` section:

- The order stays: first what the target itself uses (`view:"out"`), then the files that use it (`view:"in"`).
- There are no `reference_module` or `reference_external_package` rows with `view:"in"`. They describe the importing files, the target, the other modules those files use, and the packages they use.
- `meta.references.in.fullDetailOnly` counts the rows left out, as `{modules, externalPackages}`. A kind without any isn't there, and neither is the field when nothing was left out.
- `meta.references.in.files` is `{total, omitted}`. `total` counts the distinct files with a reported row that uses the target, in the files the call searched. `omitted` counts the distinct files with such a row after this page, even if another row of that file was already shown. Both are written when they are zero. The `status` beside them says whether the evidence is complete.
- When `omitted` isn't zero, the section has `truncated:true` and `truncationReason:"response_bytes"`. This alone doesn't make it `partial`, and a partial section keeps its warning codes. A page cut by the `--text-results` size, or by the size of the whole answer, is still `partial` too, as before.
- `offset`, `nextOffset` and `page.total` count positions in the full list, the rows left out included. A compact page steps over those, so it can have fewer rows than its offsets suggest. If it ends right before them and files that use the target follow, `nextOffset` is where they start, so `detail:"full"` shows them from there. An `offset` among them starts, in a compact answer, at the first row after them. When nothing but them is left, `nextOffset` is null. The `count` of an `over_budget` omission counts only rows that a compact answer will show.

This replaces, for these sections, #1852's sentence that rows and their order and counts are those of the full answer, and #1672's that module and package rows are unchanged. It makes an exception to #1584's rule that a further page alone is not `truncated`, only when files that use the target are still to come.

`toolVersion` stays **90**, which no release has yet.
