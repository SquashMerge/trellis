# Amendment (#1972): the installed block says what `complete` doesn't cover

- **Issue:** [#1972](https://github.com/SquashMerge/trellis/issues/1972)
- **Owner ruling:** see Ratification.
- **Date:** 2026-12-26
- **Ratification:** proposed, pending the owner's approval
- **Amends:** [#1744 usage text](1744-usage-text.md#amendment-1744-usage-text-for-explore-search-and-show)

`trellis install` writes a block that says "A list with status `complete` needs no grep." An agent
could take that to mean that nothing else uses the function. The sentence is also not about `callees`,
or about files that `paths` left out. It becomes:

> A `callers` list with status `complete` needs no grep for more calls by that name in the files it searched, but it doesn't cover other uses, such as callbacks or calls by another name or from another language.

The rest of the block is unchanged. A rerun of `trellis install` updates a
block written before.
