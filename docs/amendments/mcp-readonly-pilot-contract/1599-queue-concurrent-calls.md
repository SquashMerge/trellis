# Amendment (#1599): queue concurrent calls behind bounded FIFO admission

- **Issue:** [#1599](https://github.com/SquashMerge/trellis/issues/1599)
- **Owner ruling:** Queue calls at capacity under fixed wait and queue bounds (owner, 2026-12-08, on [#1599](https://github.com/SquashMerge/trellis/issues/1599)).
- **Date:** 2026-12-08
- **Ratification:** proposed, for ratification under the supervisor's delegation
- **Amends:** [Result completeness, bounds and failure precedence](../../mcp-readonly-pilot-contract.md#result-completeness-bounds-and-failure-precedence)

This supersedes the no-queue and acceptance-to-work-deadline rules in Decision 0009 §7.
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

- Full queue: `Too many queued tool calls on this connection (limit 12)`
- Expired wait: `Tool call exceeded the admission queue wait (limit 10 seconds)`
- Worker start failure: `Could not start a tool call worker; retry shortly`

Non-call admission is unchanged. The catalog text and `toolVersion` are unchanged.
