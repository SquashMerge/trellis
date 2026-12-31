# Amendment (#1972): the installed block says what `complete` doesn't cover

- **Issue:** [#1972](https://github.com/SquashMerge/trellis/issues/1972)
- **Owner ruling:** "yes, same terms for the new order and words" (owner, 2026-12-26), which means the terms of [#1966](1966-uses-in-callers.md): the text may be merged once the supervisor and both reviewers approve it.
- **Date:** 2026-12-26
- **Ratification:** ratified under the owner's ruling above, after the supervisor and both reviewers approved this text
- **Amends:** [#1744 usage text](1744-usage-text.md#amendment-1744-usage-text-for-explore-search-and-show)

`trellis install` writes a block that says "A list with status `complete` needs no grep." An agent
could take that to mean that nothing else uses the function. The sentence is also not about `callees`,
or about files that `paths` left out. It becomes:

> For a `complete` `callers` list, skip grep when you only need the measured calls by that name in the searched files. Search or trace other uses, such as callbacks or calls by another name or from another language.

It says "measured calls" because a `complete` list can still miss a call by that name, for example
when several modules load the same Rust file
([known limitations](../../known-limitations.md#rust-files-that-several-modules-load), #1819).

To keep the block short, "a change that crosses directories" becomes "a change across directories".
The rest is unchanged. A rerun of `trellis install` updates a block written before.

*Amended by [#2103: the installed guide says when Trellis pays off](2103-shorter-guide.md).*
