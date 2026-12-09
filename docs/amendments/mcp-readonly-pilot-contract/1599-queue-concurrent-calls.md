# Amendment (#1599): queue concurrent calls behind bounded FIFO admission

- **Issue:** [#1599](https://github.com/SquashMerge/trellis/issues/1599)
- **Owner ruling:** Queue calls at capacity under fixed wait and queue bounds (owner, 2026-12-08, on [#1599](https://github.com/SquashMerge/trellis/issues/1599)).
- **Date:** 2026-12-08
- **Ratification:** Ratified by the supervisor on 2026-12-09 under the owner's amendment-ratification delegation (2026-11-08): it implements the owner's #1599 ruling (queue calls at capacity under fixed wait and queue bounds). Text cleared by Prime at 582525a7 (PR #1605)
- **Amends:** [Result completeness, bounds and failure precedence](../../mcp-readonly-pilot-contract.md#result-completeness-bounds-and-failure-precedence); [MCP read-only pilot: first-release wire contract](../../mcp-readonly-pilot-contract.md#mcp-read-only-pilot-first-release-wire-contract); [Amendment (#528): imported evidence and agent-sized responses](../../mcp-readonly-pilot-contract.md#amendment-528-imported-evidence-and-agent-sized-responses); [`trellis_search_symbols` (#211)](../../mcp-readonly-pilot-contract.md#trellis_search_symbols-211); [Incoming calls (syntax tier)](../../mcp-readonly-pilot-contract.md#incoming-calls-syntax-tier); [One no-argument proposal prompt](../../mcp-readonly-pilot-contract.md#one-no-argument-proposal-prompt); [Hand-reviewed contract checks (not executed tests)](../../mcp-readonly-pilot-contract.md#hand-reviewed-contract-checks-not-executed-tests); [7. MCP calls](../../semantic-evidence/decisions/0009-checkout-worker.md#7-mcp-calls); [T02 — Locations and store responsibilities](../../local-topology.md#t02--locations-and-store-responsibilities); [Optional vector budget (supervisor review direction, 2026-10-26)](../../semantic-evidence/decisions/0018-semantic-symbol-retrieval.md#optional-vector-budget-supervisor-review-direction-2026-10-26)

This supersedes the no-queue, acceptance-to-work-deadline, and five-second relay
backstop rules in Decision 0009 §7, and the call capacity messages in #528.
It also supersedes the vector budget start in Local Topology T02 and Decision
0018: the single 3,000ms optional vector budget starts at worker admission,
within the five-second work deadline, and does not reset on retries.
The required incoming caller list and proposal prompt likewise use that work
deadline. Invalid tool calls bypass the FIFO and keep the original five-second
daemon acceptance deadline.
After application validation, requests sharing the tool-call worker path (including
`prompts/get`) start in arrival order within a connection. A single admission owner
grants capacity only when both limits allow it: at most four active calls per connection
and 16 live call workers per daemon. Active slots are held until the outcome is written
or suppressed; worker permits are held until the worker exits. Queued calls hold neither.
Permit release wakes waiting calls without polling. Ordering between connections is
unspecified.

A connection holds at most 12 waiting calls (at most 16 active plus waiting). A call
can wait at most ten seconds from receipt of its complete frame at the daemon. The
five-second work deadline starts when both permits are granted, so queue wait plus the
work deadline is at most 15 seconds. The stdio relay uses 15 seconds from its own frame
receipt as its client-facing backstop. Cancellation, disconnect or dropping a queued
call removes it without starting work.

Queue overflow and wait expiry are retryable `too_many_requests` failures in the
pre-resolution shape and do not start work. The error and tool summary say:

- Full daemon queue: `Too many queued tool calls on this connection (limit 12)`
- Relay outstanding-call limit: `Too many outstanding tool calls on this connection (limit 16)`
- Expired wait: `Tool call exceeded the admission queue wait (limit 10 seconds)`
- Worker start failure: `Could not start a tool call worker; retry shortly`

Non-call admission is unchanged. The catalog text and `toolVersion` are unchanged.
