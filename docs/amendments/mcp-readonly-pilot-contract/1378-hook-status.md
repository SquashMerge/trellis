# Amendment (#1378): a read-only query for whether the events hook fires

- **Issue:** [#1378](https://github.com/SquashMerge/trellis/issues/1378)
- **Owner ruling:** a new top-level read-only `trellis doctor`, plus A2, a read-only daemon query for the last hook poll (owner, 2026-12-03, recommendation 6 of the #1378 design note).
- **Date:** 2026-12-03
- **Ratification:** Ratified by the supervisor on 2026-12-03 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's 2026-12-03 #1378 rulings (all ten design recommendations, Copilot ruling B), as confirmed in review.
- **Amends:** [Protocol, negotiation and transport](../../mcp-readonly-pilot-contract.md#protocol-negotiation-and-transport)

#1378 asks `trellis doctor` to report whether the hooks actually fire. Doctor can't read a
client's hook configuration and know it ran, so it asks the daemon, which already holds
[#1463's hook sessions](1463-events-prompt-hook.md) in memory.

- **Daemon protocol.** A new daemon-socket operation, `events_hook_status`, with the closed
  payload `{workspace}`. The checkout is resolved read-only, exactly as `events_pending`
  resolves it: no marker, attachment, activation or Git, and only a Git checkout. The reply is
  `{hookSessions, newestPollAgeSec}`: how many of #1463's hook sessions on that checkout are
  live (polled within the 60-minute expiry), and how many whole seconds ago the most recent of
  them polled, or `null` when there are none.
- **Read-only.** The query never registers a session, never takes a session's events, and
  never expires or evicts one, so it changes nothing #1463 decides. It adds no state:
  sessions stay in memory and a daemon restart still loses them all.
- **Doctor.** `trellis doctor` sends it with one 2 s deadline covering connect, request and
  reply, and never starts the daemon. It shows "last polled N s ago", "never polled since the
  daemon started" (no live session), or that the daemon isn't running.
