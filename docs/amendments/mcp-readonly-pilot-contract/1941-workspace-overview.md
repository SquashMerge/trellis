# Amendment (#1941): the workspace overview

- **Issue:** [#1941](https://github.com/SquashMerge/trellis/issues/1941)
- **Owner ruling:** the five sentences below are approved (owner, 2026-12-25)
- **Date:** 2026-12-25
- **Ratification:** ratified by the owner
- **Amends:** [#1744 workspace declaration](1744-explore-workspace-target.md#declaration), [#1852 metadata](1852-short-compact-answers.md#metadata)

For `declaration` of `kind:"workspace"`:

1. Apps are listed by file count, largest first; the files in no app are one row in the same
   order.
2. When the page leaves rows out, the answer says `truncated:true` with the reason `limit`, or
   `response_bytes` when bytes cut it. `meta.workspace.apps` has `total`, the number of apps,
   and `omitted`, how many come after this page.
3. A compact answer names the languages without files in one list, `languagesWithoutFiles`,
   instead of a row for each.
4. The server's limits and the search model's configuration, paths included, are only in
   `detail:"full"`. Whether search works, and why not, stays, as do coverage and semantic
   status.
5. `meta.workspace.next` names a useful next call: the callers of a function, with
   `kind:"symbol"`.
