# Amendment (#1463): events in the prompt, through a client hook

- **Issue:** [#1463](https://github.com/SquashMerge/trellis/issues/1463)
- **Owner ruling:** keep the hook-plus-CLI design as filed; Trellis does not push into a terminal (owner, 2026-12-01, on [#1463](https://github.com/SquashMerge/trellis/issues/1463)). The supervisor decided the open design points below under that ruling.
- **Date:** 2026-12-01
- **Ratification:** Ratified by the supervisor on 2026-12-02 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's 2026-12-01 ruling on #1463 (hook plus CLI, not push-into-terminal) and the supervisor's decisions on its open points (explicit client session ID, registration on first poll, 60-minute in-memory expiry, 32-session cap).
- **Amends:** [Protocol, negotiation and transport](../../mcp-readonly-pilot-contract.md#protocol-negotiation-and-transport)

This extends [#1456's events](1456-events-extension.md) to clients without MCP Events. It
adds a CLI command that a client's prompt hook runs; the hook's output becomes part of the
agent's next prompt. #1456's event types, their meaning, coalescing and read-only rules are
unchanged, and so is everything an MCP session sees.

- <a id="command"></a>**Command.** `trellis events pending --session <id> [--workspace <path>] [--format
  text|json]` prints the events not yet delivered to that client session, and printing them
  marks them delivered. With nothing pending it prints nothing and exits 0, in either format.
  `--workspace` selects the checkout as other CLI commands do (omitted: the nearest Git
  checkout from the working directory); the daemon resolves it read-only, as an event stream's
  `workspace` (#1456): no marker, attachment, activation or Git, and only a Git checkout.

  *Proposed amendment [#1744: explicit optional rendering profile](1744-explore-profile-text.md#events-and-hook-rendering).*

  *Amended by [#1744: usage text for Explore, search and show](1744-usage-text.md): the rendering option is gone.*
- **Session identity.** The client's own session ID, passed explicitly; Trellis never
  generates one. It is 1 to 128 bytes of printable ASCII (0x20–0x7E), checked by the CLI before
  it connects and again by the daemon; anything else is `invalid_request`. In Claude Code the
  `UserPromptSubmit` hook reads `session_id` from its JSON input.
- **Registration and delivery.** A session is identified by its ID and checkout. Its first
  poll registers it: one #1456 subscription per event type in the checkout's hub, registering
  interest only. That poll prints nothing, and nothing published before it is delivered (at
  most once). Each later poll takes, per type, what its subscription has pending, exactly as a
  stream derives it, so a burst between two prompts is at most one item per language, one
  deviations item and one per attention episode. An attention episode that ended before the
  next poll is not reported, as for a stream. Events flow while the checkout's runtime is
  active.
- **Retention.** Session state is in memory only and is lost when the daemon restarts. A
  session expires 60 minutes after its last poll; the daemon's lifecycle owner drops it at
  that deadline, with no thread of its own. The daemon keeps at most 32 hook sessions across
  all checkouts; registering another evicts the one polled least recently. This limit is
  separate from the eight streams of an MCP connection. Hook sessions never keep the daemon or
  a checkout alive.
- <a id="output"></a>**Output.** Text is one sentence per event, each at most 512 bytes, written by Trellis from
  its own vocabulary and numbers: a language name, an index revision, counts and a state. No
  path, rule ID, producer name, run ID or reason from the checkout appears. The sentences
  report state, name a read-only tool or `trellis producer status` for details, and never ask
  for a producer run. `--format json` prints the same items as a JSON array of `{name,
  timestamp, message}`, where `name` is the event type and `timestamp` #1456's. One poll prints
  at most 16 items; past that, the 16th says how many more were not shown (the types' own
  bounds keep a poll below it).

  *Proposed amendment [#1744: profile-safe hook sentences](1744-explore-profile-text.md#events-and-hook-rendering).*

  *Amended by [#1744: usage text for Explore, search and show](1744-usage-text.md): the sentences name Explore.*
- **Failures.** The command never starts the daemon. It connects once, and one 2 s deadline
  covers the whole exchange: the connect, the request write and every reply read. The connect
  is a single non-blocking attempt, so a listener with a full accept queue fails it at once;
  only a connect still in progress is waited on, within the deadline. Nothing is connected or
  sent once the deadline has passed. No daemon, a full accept queue, or a refused or timed-out
  connect is `daemon_unavailable`, with nothing sent; once the request may have been delivered,
  a missing or late reply is `outcome_unknown`. A poll is never sent twice. A failure prints nothing on stdout and
  exits non-zero with the typed error on stderr. The documented hook appends `|| true`, so no
  failure blocks a prompt.
- **Read-only.** A poll reports published state. It never starts, approves, retries or
  cancels a producer, enqueues work, writes the index, takes an admission lease, or activates
  or attaches a checkout.
- <a id="daemon-protocol"></a>**Daemon protocol.** The CLI sends `events_pending` with the closed payload
  `{session, workspace}`; the reply is `{events, registered, ready}`. `ready` is true when
  every one of the session's three subscriptions has a baseline. A subscription adopts the
  hub's current state as its baseline at registration when that type is already observed
  (another subscription keeps it read), and otherwise takes the event owner's first reading
  after registration. So a session can be `registered` and `ready` on the same poll, with no
  reading after it. From `ready` on, the changes the owner publishes are pending for it, subject
  to #1456's coalescing and reset rules: a rules reset is silent, and an attention episode that
  ended before the next poll is not reported.

  *Proposed amendment [#1744: optional toolSet without a session change](1744-explore-profile-text.md#events-and-hook-rendering).*

  *Amended by [#1744: one tool set, Explore, search and show](1744-tool-profiles.md#the-set): the payload is `{session,workspace}` again, without `toolSet`.*
- **Not here.** `trellis install` (#1378) will register the hook later; the other agent
  hooks (#1375, #1379) are separate. This amendment documents the hook snippet only
  ([quickstart](../../quickstart.md#events-in-the-prompt-clients-without-mcp-events)).
