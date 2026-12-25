# Amendment (#1744): usage text for Explore, search and show

- **Issue:** [#1744](https://github.com/SquashMerge/trellis/issues/1744), slice 7 ([#1903](https://github.com/SquashMerge/trellis/issues/1903))
- **Owner ruling:** on 2026-12-24 the owner directed that the 15 old tools go away in 0.3, with no `full` set in between, and that the benchmark runs before the release ([ruling](https://github.com/SquashMerge/trellis/issues/1744#issuecomment-8052241351)); the rest follows the design the owner accepted on 2026-12-17 ([design](../../design/1744-explore-first-surface.md))
- **Date:** 2026-12-24
- **Ratification:** proposed, for ratification under the supervisor's delegation
- **Amends:** [#1744 profile-safe guidance](1744-explore-profile-text.md#skills-and-proposal-prompt), [#1744 event text](1744-explore-profile-text.md#events-and-hook-rendering), [#1437 skills](1437-usage-skills.md#skill-serving-and-lookup), [#1437 prompt](1437-usage-skills.md#composed-proposal-prompt), [#1456 event descriptions](1456-events-extension.md#event-descriptions), [#1463 command](1463-events-prompt-hook.md#command), [#1371 pointer line](1371-rules-summary-block.md#pointer)

No text that Trellis serves or installs names a tool that is gone.

- **Skills.** The skills extension serves the four skills again, with the same names, files,
  URIs and lookup rules as [#1437](1437-usage-skills.md). Their text is rewritten for the three
  tools. The empty list and the refused skill URIs of the `explore` and `preview` sets are gone.
- **Prompt, events and hints.** `trellis_propose_rules`, the event descriptions, the event
  hook's sentences and every `nextCall` have the text that `explore` had.
- **The grade hook's last line** ([#1375](1375-turn-grading-hook.md)) says "Trellis's MCP tools
  explain a row." in place of "trellis_rules_explain explains a row."
- **The rules summary block's pointer** (#1371) names `trellis rules check`.

**The `trellis:tools` block** that `trellis install` writes:

> - Start with `trellis_explore` on `target:"."`, `kind:"workspace"`: the languages, the apps and what evidence each language has.
> - Find code with `trellis_search`, by name or by meaning, instead of grep. Pass a hit's `kind` and `target` to `trellis_explore`.
> - A function's answer has its declaration, callers and callees. Page a section with its `nextOffset` as `offset` and the answer's basis as `expectedBasis`. A list with status `complete` needs no grep.
> - Read files with your own file-reading tool.
> - Before finishing a change that crosses directories, read the workspace's rules: `target:"."`, `kind:"workspace"`, `aspects:["rules"]`.
> - The skills `trellis:explore-checkout`, `trellis:impact-analysis`, `trellis:evidence-freshness` and `trellis:propose-rules` have the details.
