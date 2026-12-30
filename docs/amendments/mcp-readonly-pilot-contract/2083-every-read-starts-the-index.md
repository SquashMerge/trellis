# Amendment (#2083): every MCP read starts the index

- **Issue:** [#2083](https://github.com/SquashMerge/trellis/issues/2083)
- **Owner ruling:** "Yes approve" to this text (owner, 2026-12-30). It follows [#842](https://github.com/SquashMerge/trellis/issues/842) (owner, 2026-11-09), under which CLI reads start the index "the way MCP and `trellis serve` do".
- **Date:** 2026-12-30
- **Ratification:** ratified under the owner's ruling above, after both reviewers approved this text
- **Amends:** [MCP pilot scope](../../mcp-readonly-pilot-contract.md#mcp-read-only-pilot-first-release-wire-contract), [Shared schema and limits](../../mcp-readonly-pilot-contract.md#shared-schema-and-limits), [Proposal prompt](../../mcp-readonly-pilot-contract.md#one-no-argument-proposal-prompt), [Error table](../../mcp-readonly-pilot-contract.md#result-completeness-bounds-and-failure-precedence), [Snapshot eligibility (W8)](../../mcp-readonly-pilot-contract.md#snapshot-eligibility-w8), [#1584 admission](1584-explore.md#admission-hints-and-fit), [#1744 resolution and admission](1744-explore-workspace-target.md#resolution-and-admission), [T03](../../local-topology.md#t03--use-locks-daemon-ownership-and-reads), [T04](../../local-topology.md#t04--one-native-queue-and-explicit-requests)

`toolVersion` is **100** (previously 99).

**A read starts the index.** In a checkout without a valid published head, a valid call of
`trellis_explore`, `trellis_search` or `trellis_show`, whatever its target, starts the checkout, and
with it the first index or its recreation after an upgrade. Until now only Explore's workspace target
did. This holds for the session's own checkout, for one selected with `workspace`, and for the prompt
`trellis_propose_rules`. A read puts nothing in the request queue, and automatic producer runs keep
their own rules (Decision 0009).

**The answer until then** is still `index_not_ready` with `retryable:true` and a null basis; the call
doesn't wait for the index. While a large index is being written, it can be `rebuild_in_progress`
instead, which is also retryable. Once the first head is published, repeating the same call is
answered normally; an old `expectedBasis` then conflicts as usual (`stale` in `trellis_show`).

**New fields.** The closed `Failure` schema of `trellis_search` and `trellis_show` gets the optional
`indexState` and `progress` that Explore's already has (#1744). All three tools give them for every
target. They are left out if the answer comes before startup, for example while a checkout is
closing. The prompt's `error.data` stays as it is, without these two fields.

**If that index can't be built.** After five failed attempts (#401), whether first index or
recreation, tools and prompt answer `store_unavailable` with `retryable:false`, and the message names
the recorded reason. Trellis keeps trying in the background, so a later call is answered once the
cause is gone. If the checkout can't even start, for example because the disk is already full, the
first call answers `store_unavailable` with its usual message, and the next call tries again. Other
failures keep their codes.

**What starts nothing:** a call with invalid arguments, a `workspace` that isn't a verified checkout,
`tools/list` and event subscriptions. Hooks are unchanged.
