# Amendment (#2103): the installed guide says when Trellis pays off

- **Issue:** [#2103](https://github.com/SquashMerge/trellis/issues/2103)
- **Owner ruling:** "Yes" to this text (owner, 2026-12-31)
- **Date:** 2026-12-31
- **Ratification:** ratified under the owner's ruling above
- **Amends:** [#1744 usage text](1744-usage-text.md#amendment-1744-usage-text-for-explore-search-and-show), [#1972 the installed block](1972-complete-in-the-tools-block.md#amendment-1972-the-installed-block-says-what-complete-doesnt-cover)

The bullets of the `trellis:tools` block become:

> - Looking for a name in code? Ask `trellis_search` before grep; it lists declarations with that name. Several words search by meaning.
> - For callers, pass `target` to `trellis_explore` with `kind:"symbol"`, `aspects:["callers"]` (default 6 rows; pass `limit:50` or page with `nextOffset` and `expectedBasis`). For a `complete` `callers` list, skip grep when you only need the measured calls by that name in the searched files. Search or trace other uses, such as callbacks or calls by another name or from another language.
> - Grep is enough for messages, configuration and docs, or a few known files.
> - If `.trellis/rules.toml` exists: before finishing a change across directories, read the rules: `target:"."`, `kind:"workspace"`, `aspects:["rules"]`.
> - The skills `trellis:explore-checkout`, `trellis:impact-analysis`, `trellis:evidence-freshness` and `trellis:propose-rules` have the details.

*Amended by [#2104: a single exact match also lists its first callers](2104-callers-in-search.md).*

Two things leave the block: the overview as the first step, and the sentence about the file-reading tool. The skills keep both.

`docs/mcp-tools.md` and `docs/quickstart.md` no longer tell agents to start every session with the overview. They name it for a repository that the agent doesn't know.

A rerun of `trellis install` updates a block written before.
