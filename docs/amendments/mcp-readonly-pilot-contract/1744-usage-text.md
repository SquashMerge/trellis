# Amendment (#1744): usage text for Explore, search and show

- **Issue:** [#1744](https://github.com/SquashMerge/trellis/issues/1744), slice 7 ([#1903](https://github.com/SquashMerge/trellis/issues/1903))
- **Owner ruling:** on 2026-12-24 the owner directed that the 15 old tools go away in 0.3, with no `full` set in between, and that the benchmark runs before the release ([ruling](https://github.com/SquashMerge/trellis/issues/1744#issuecomment-8052241351)); the rest follows the design the owner accepted on 2026-12-17 ([design](../../design/1744-explore-first-surface.md))
- **Date:** 2026-12-24
- **Ratification:** ratified by the supervisor under the owner's delegation, 2026-12-25
- **Amends:** [#1744 profile-safe guidance](1744-explore-profile-text.md#skills-and-proposal-prompt), [#1744 event text](1744-explore-profile-text.md#events-and-hook-rendering), [#1437 skills](1437-usage-skills.md#skill-serving-and-lookup), [#1437 prompt](1437-usage-skills.md#composed-proposal-prompt), [#1456 event descriptions](1456-events-extension.md#event-descriptions), [#1463 command](1463-events-prompt-hook.md#command), [#1371 pointer line](1371-rules-summary-block.md#pointer), [#1375 report](1375-turn-grading-hook.md#amendment-1375-grade-each-agent-turn-through-a-client-hook), [#1463 output](1463-events-prompt-hook.md#output), [#1639 lookup failures](1639-explore-lookup-failures.md#lookup-failures), [#1373 rules diff](../rules/1373-rules-diff.md#answer), [#1376 proposed diff](../rules/1376-proposed-diff.md#answer), [#1459 base worktree](../rules/1459-base-workspace.md#answer), [#1267 unassigned files](../rules/1267-unassigned-forbid.md#amendment-1267-unassigned--forbid-makes-unassigned-production-files-deviations)

No text that Trellis serves or installs names a tool that is gone.

- **Skills.** The skills extension serves the four skills again, with the same names, files,
  URIs and lookup rules as [#1437](1437-usage-skills.md). Their text is rewritten for the three
  tools. The empty list and the refused skill URIs of the `explore` and `preview` sets are gone.
- **Prompt, events and hints.** `trellis_propose_rules`, the event descriptions, the event
  hook's sentences and every `nextCall` have the text that `explore` had.
- **The grade hook's last line** ([#1375](1375-turn-grading-hook.md)) says "Trellis's MCP tools
  explain a row." in place of "trellis_rules_explain explains a row."
- **The rules summary block's pointer** (#1371) names `trellis rules check`.
- **`trellis rules for`** names `trellis rules check` in its limitations.
- **A removed tool's name as an Explore target** answers `unsupported_target`, as
  [#1639](1639-explore-lookup-failures.md#lookup-failures) has it, with "This tool was removed;
  use trellis_explore or trellis_search".

**The rules diff's `nextCall`** ([#1373](../rules/1373-rules-diff.md#answer)) is now

```text
{tool:"trellis_explore",arguments:{schemaVersion:1,target:<rule>,kind:"rule",
  instance:{target,destination?},expectedBasis,workspace?}}
```

Explore reads a checkout's current head only. A `fixed`, `disappeared` or `unmatched` change
points at the base's instance, and any other change at the later side's, when that side is its
checkout's head. When the later side isn't, as a proposal
([#1376](../rules/1376-proposed-diff.md#answer)), the change points at the base's instance if the
base is a head and has one. Otherwise it has no `nextCall`: a `fixed` change against an older
`--base` has none, even when the instance conforms at the head. Across worktrees both sides can be
heads ([#1459](../rules/1459-base-workspace.md#answer)). A null destination is left out
([#1267](../rules/1267-unassigned-forbid.md)). Nothing else in the diff changes, and
`rulesDiffVersion` stays `rules-diff:v1`.

**The `trellis:tools` block** that `trellis install` writes:

> - Start with `trellis_explore` on `target:"."`, `kind:"workspace"`: the languages, the apps and what evidence each language has.
> - Find code with `trellis_search`, by name or by meaning, instead of grep. Pass a hit's `kind` and `target` to `trellis_explore`.
> - A function's answer has its declaration, callers and callees. Page a section with its `nextOffset` as `offset` and the answer's basis as `expectedBasis`. A list with status `complete` needs no grep.
> - Read files with your own file-reading tool.
> - Before finishing a change that crosses directories, read the workspace's rules: `target:"."`, `kind:"workspace"`, `aspects:["rules"]`.
> - The skills `trellis:explore-checkout`, `trellis:impact-analysis`, `trellis:evidence-freshness` and `trellis:propose-rules` have the details.

*Amended by [#1972: the installed block says what `complete` doesn't cover](1972-complete-in-the-tools-block.md).*

*Amended by [#2103: an exact name answers with exact matches only](2103-exact-name-answers.md).*

*Amended by [#2103: the installed guide says when Trellis pays off](2103-shorter-guide.md).*

*Amended by [#2172: `references` of a symbol answers with its `callers` list](2172-references-of-a-symbol.md).*
