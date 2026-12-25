# Amendment (#1744): one tool set, Explore, search and show

- **Issue:** [#1744](https://github.com/SquashMerge/trellis/issues/1744), slice 7 ([#1903](https://github.com/SquashMerge/trellis/issues/1903))
- **Owner ruling:** on 2026-12-24 the owner directed that the 15 old tools go away in 0.3, with no `full` set in between, and that the benchmark runs before the release ([ruling](https://github.com/SquashMerge/trellis/issues/1744#issuecomment-8052241351)); the rest follows the design the owner accepted on 2026-12-17 ([design](../../design/1744-explore-first-surface.md))
- **Date:** 2026-12-24
- **Ratification:** ratified by the supervisor under the owner's delegation, 2026-12-25
- **Amends:** [#1597 tool catalog](1597-default-catalog-without-read-source.md#tool-catalog), [the `preview` set](1744-trellis-search.md#the-preview-set), [#1584 session selection](1584-explore.md#session-selection-and-input), [`trellis_show` (#818)](../../mcp-readonly-pilot-contract.md#trellis_show-818), [#1463 daemon protocol](1463-events-prompt-hook.md#daemon-protocol), [protocol](../../mcp-readonly-pilot-contract.md#protocol-negotiation-and-transport), [#1875 identity](1875-identity-skills-prompts.md#amendment-1875-the-restart-check-covers-skills-and-prompts)

`toolVersion` is **90**.

## The set

*Amended by [#1744: the 15 older tools are removed](1744-remove-legacy-catalog.md): their code and `--classic-tools` are gone from every build.*

`trellis mcp` lists and accepts exactly `trellis_explore`, `trellis_search` and
`trellis_show`, in that order, in both protocol modes. `trellis_show` is the
[retargeted form](1744-show-targets.md). These are the tools and contracts that `preview`
had. Any other name, those of the 15 removed tools included, is an unknown tool: the protocol
error `-32602`, before any dispatch.

No option of a release build selects another set. `trellis mcp` has no `--tools` option: with
one, with or without a value, it exits with a usage error that says to run `trellis install`.
`trellis events pending` has none either, and the daemon's `events_pending` payload is
`{session,workspace}` again. The MCP attach payload has no `toolSet`. `--full-output-schemas`
and `--text-results` are unchanged.

[#1875](1875-identity-skills-prompts.md) has the MCP identity bind the entries, skills and
prompts of every tool set. There is one set, so it binds that one's.

When a daemon refuses the server's first attach for its identity, the server has just started
from the installed binary, so the daemon is usually the older part. The `mcp_restart_required` message
then says to run `trellis daemon stop` and restart the MCP server. A refusal after a reconnect
keeps the message to restart the MCP server. The code and `retryable:false` are the same.

The older tools' code is still in the source until a later change removes it. Only a build with
the `test-support` feature can serve them, for its tests: the hidden `trellis mcp
--classic-tools` asks for them, and the attach payload then has `classicTools: true`. A release
build knows neither.

Statements in earlier amendments about the `default`, `all`, `explore` and `preview` sets no
longer apply. What they say of `preview`'s tools, budgets and answers applies to this set.

## Budgets

Code-mode discovery of the set is at most 3,584 bytes: Explore's entry at most 1,664, search's
1,000 and show's 864. The `tools/list` frame, with the largest request ID, is at most 16,384
bytes in both protocol modes. With `--full-output-schemas` it stays under #1725's cap and
headroom.

## Install and doctor

`trellis install` writes the same MCP entry as before, without `--tools`, so an entry it wrote
needs no change and gets the new set with the new binary. The instruction block's text is new
([#1744: text](1744-usage-text.md)). Until `trellis install` runs again, a checkout keeps the old
block, which names tools that are gone. Doctor reports that block, and an entry with `--tools`,
as different, and a rerun of `trellis install` replaces both.
