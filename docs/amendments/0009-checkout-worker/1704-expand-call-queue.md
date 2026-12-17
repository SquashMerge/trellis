# Amendment (#1704): Queue calls past the 16-call relay limit

- **Issue:** [#1704](https://github.com/SquashMerge/trellis/issues/1704)
- **Owner ruling:** [Queue concurrent calls with a fixed queue and wait bound; defer Explore batching](https://github.com/SquashMerge/trellis/issues/1704#issuecomment-7712631876).
- **Date:** 2026-12-14
- **Ratification:** Ratified by the supervisor on 2026-12-15 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's #1704 rulings (2026-12-14: queue calls past the limit instead of rejecting them; 2026-12-15: double the concurrent calls per connection), giving 8 active and 32 waiting calls per connection (40 outstanding) with 16 call workers per daemon and a 10-second queue wait, as confirmed in the supervisor's source review.
- **Amends:** [7. MCP calls](../../semantic-evidence/decisions/0009-checkout-worker.md#7-mcp-calls); [Amendment (#528): imported evidence and agent-sized responses](../../mcp-readonly-pilot-contract.md#amendment-528-imported-evidence-and-agent-sized-responses) (Capacity messages)

This supersedes the per-connection active, waiting, and outstanding-call bounds in [#1599](../mcp-readonly-pilot-contract/1599-queue-concurrent-calls.md). A connection can hold up to **32 waiting calls**, in addition to its **eight active calls**. The stdio relay forwards up to **40 outstanding calls** to give the daemon room for both. The daemon-wide limit remains **16 live call workers**.

Validated calls start in arrival order within their connection, as soon as both an active slot and a worker permit are available. A queued call retains its bounded request and holds neither permit. Cancellation removes it immediately when processed, freeing its place without dispatch. Closing the connection drops all its queued calls. Running calls keep the existing cancellation semantics.

The wait to acquire both permits is still limited to **10 seconds** from receipt of the complete frame at the daemon. The **five-second** work deadline starts at the grant, and the relay retains its **15-second** client-facing backstop. Overflow and wait expiry still report the retryable pre-resolution `too_many_requests`:

- Full daemon queue: `Too many queued tool calls on this connection (limit 32)`
- Relay outstanding-call limit: `Too many outstanding tool calls on this connection (limit 40)`
- Expired wait: `Tool call exceeded the admission queue wait (limit 10 seconds)`

Workspace Describe and its full output schema report the new per-connection concurrency limit of eight. `toolVersion` is **69**. Non-call limits are unchanged.
