# Amendment (#1621): attribute explain references to the nearest eligible declaration

- **Issue:** [#1621](https://github.com/SquashMerge/trellis/issues/1621)
- **Owner ruling:** none recorded for this amendment; implements the [nearest-owner follow-up in #990](990-explain-group-by-declaration.md#follow-ups)
- **Date:** 2026-12-12
- **Ratification:** Ratified by the supervisor on 2026-12-12 under the owner's amendment-ratification delegation (2026-11-08): it implements the nearest-owner follow-up named in the ratified #990 amendment. Text cleared by Prime at 19923ae9 (PR #1657)
- **Amends:** [Group explanation references by declaration (#990)](990-explain-group-by-declaration.md#group-explanation-references-by-declaration)

This amendment supersedes #990's ownership rule for `groupBy:"declaration"`.
Use the indexed declaration intervals to choose the smallest byte range that
contains the evidence site among eligible declarations. Eligible declarations are
functions, methods and types, plus namespaces, implementations, aliases and
variables whose indexed ancestors are all file modules or namespaces. Parameters,
locals, fields and the synthetic file module are not eligible. A site in a
parameter or local initializer can therefore belong to its enclosing callable;
a site in a field initializer can belong to its enclosing type. An eligible
nested declaration gets its own sites rather than passing them to an ancestor.

On equal enclosing ranges, prefer the deepest indexed ancestor chain. If that
still leaves a tie, if there is no eligible owner, or if an evidence entry has
no range, count the site in its document's `attribution:"file", declaration:null`
bucket. Each site counts once. A named group's stable lookup key, when available,
comes from the selected declaration's document, not from the evidence owner or
caller.

The ordinary evidence owner and default response are unchanged. The rules for counting, ordering and paging groups are unchanged, as are the
response schemas and catalog text. This refinement does not bump `toolVersion`
because it does not change the catalog text.
