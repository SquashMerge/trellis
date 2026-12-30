# Amendment (#2083): every MCP read starts the index

- **Issue:** [#2083](https://github.com/SquashMerge/trellis/issues/2083)
- **Owner ruling:** none yet for this text. It follows [#842](https://github.com/SquashMerge/trellis/issues/842) (owner, 2026-11-09), under which CLI reads start the index "the way MCP and `trellis serve` do".
- **Date:** 2026-12-30
- **Ratification:** proposed, for the owner's ruling
- **Amends:** [MCP pilot scope](../../mcp-readonly-pilot-contract.md#mcp-read-only-pilot-first-release-wire-contract), [Shared schema and limits](../../mcp-readonly-pilot-contract.md#shared-schema-and-limits), [Proposal prompt](../../mcp-readonly-pilot-contract.md#one-no-argument-proposal-prompt), [Snapshot eligibility (W8)](../../mcp-readonly-pilot-contract.md#snapshot-eligibility-w8), [#1584 admission](1584-explore.md#admission-hints-and-fit), [#1744 resolution and admission](1744-explore-workspace-target.md#resolution-and-admission), [T03](../../local-topology.md#t03--use-locks-daemon-ownership-and-reads), [T04](../../local-topology.md#t04--one-native-queue-and-explicit-requests)

`toolVersion` is **100** (previously 99).

**A read starts the index.** In a checkout without a valid published head, a valid call of
`trellis_explore`, `trellis_search` or `trellis_show`, whatever its target, starts the checkout, and
with it the first index or its recreation after an upgrade. Until now only Explore's workspace target
did. This holds for the session's own checkout and for one selected with `workspace`. The prompt
`trellis_propose_rules` starts it too. Reads start the checkout the way any client does: they put
nothing in the request queue, and automatic producer runs keep their own rules (Decision 0009).

**The answer until then** is still `index_not_ready` with `retryable:true` and a null basis; the call
doesn't wait for the index. Once the first head is published, repeating the same call is answered
normally; an old `expectedBasis` then conflicts as usual.

**New fields.** The closed `Failure` schema of `trellis_search` and `trellis_show` gets the optional
`indexState` and `progress` that Explore's already has (#1744). All three tools give them for every
target. They are left out if the answer comes before startup, for example while a checkout is
closing. The prompt's `error.data` stays as it is, without these two fields.

**If the first index keeps failing** (five attempts, #401), tools and prompt answer
`store_unavailable` with `retryable:false`, and the message names the reason, for example a full
disk. Trellis keeps trying in the background, so a later call is answered once the cause is gone.
Other failures keep their codes.

**What starts nothing:** a call with invalid arguments, a `workspace` that isn't a verified checkout,
`tools/list` and event subscriptions. Hooks are unchanged.
