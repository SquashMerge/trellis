# Amendment (#2083): every MCP read starts the index

- **Issue:** [#2083](https://github.com/SquashMerge/trellis/issues/2083)
- **Owner ruling:** none yet for this text. It follows [#842](https://github.com/SquashMerge/trellis/issues/842) (owner, 2026-11-09), under which CLI reads start the index "the way MCP and `trellis serve` do".
- **Date:** 2026-12-30
- **Ratification:** proposed, for the owner's ruling
- **Amends:** [Snapshot eligibility (W8)](../../mcp-readonly-pilot-contract.md#snapshot-eligibility-w8), [#1744 resolution and admission](1744-explore-workspace-target.md#resolution-and-admission)

`toolVersion` is **100** (previously 99).

**A read starts the index.** In a checkout without a valid published head, a valid call of
`trellis_explore`, `trellis_search` or `trellis_show` starts the checkout's startup and first index,
whatever its target. Until now only Explore's workspace target did. This holds for the session's own
checkout and for one selected with `workspace`. The prompt `trellis_propose_rules` starts it too; its
error keeps its shape.

**The answer until then.** It is still `index_not_ready` with `retryable:true` and a null basis. For
all three tools it now also has the `indexState` and `progress` that #1744 gave only to the workspace
target. The call doesn't wait for the index. Repeating the same call succeeds once the first head is
published; no other call is needed.

**What starts nothing.** A call with invalid arguments, and a `workspace` that isn't a verified
checkout. `tools/list`, event subscriptions and hooks are unchanged.
