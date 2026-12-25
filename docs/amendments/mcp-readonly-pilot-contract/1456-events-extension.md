# Amendment (#1456): push events through the MCP Events extension

- **Issue:** [#1456](https://github.com/SquashMerge/trellis/issues/1456)
- **Owner ruling:** design approved with rulings on Q1–Q8 (owner, 2026-12-01; recorded on [#1456](https://github.com/SquashMerge/trellis/issues/1456))
- **Date:** 2026-12-01
- **Ratification:** Ratified by the owner on 2026-12-01.
- **Amends:** [Protocol, negotiation and transport](../../mcp-readonly-pilot-contract.md#protocol-negotiation-and-transport)

Trellis implements the MCP Events extension (`io.modelcontextprotocol/events`, Beta,
[SEP-3415](https://modelcontextprotocol.io/seps/3415-events-extension), specification
`specification/beta/events/events.mdx` in
[modelcontextprotocol/ext-events](https://github.com/modelcontextprotocol/ext-events)) for
push delivery only. The rulings in force: three event types, a null cursor (at most once),
a required client declaration, a silent baseline reset when the rules file changes,
subscriptions that register interest only, deviation counts summed per publication until
#1373's diff, and the bounds below.

- **Advertisement.** In modern mode `server/discover` returns
  `capabilities:{tools:{},prompts:{},resources:{},extensions:{"io.modelcontextprotocol/skills":{},"io.modelcontextprotocol/events":{}}}`;
  the rest of its result is unchanged. `resources` and the skills extension are
  [#1437's](1437-usage-skills.md); both amendments state this one shape. The events
  extension's empty settings object means no `notifications/events/list_changed`, since the
  event set is static. Legacy `initialize` is unchanged. Trellis still advertises no
  subscriptions, sampling, elicitation, tasks or roots.
- <a id="event-descriptions"></a>**Methods.** In modern mode only, `events/list` (protocol `_meta` only; no pagination,
  so a supplied cursor is `-32602`) and `events/stream`. After a legacy initialization
  every `events/*` request is `-32601`. `events/list` returns `evidence.fresh`,
  `rules.deviations_changed` and `producer.attention_needed`, each with
  `delivery:["push"]`, the closed input `{workspace?: string ≤4096}` resolved as a tool's
  `workspace` (omitted: the launch checkout), and a closed `payloadSchema`.

  *Proposed amendment [#1744: profile-safe event descriptions](1744-explore-profile-text.md#events-and-hook-rendering).*

  *Amended by [#1744: usage text for Explore, search and show](1744-usage-text.md): every connection gets those descriptions.*
- **Admission.** `events/stream` takes `{name, arguments?, cursor?, maxAgeMs?,
  heartbeatMs?, _meta}`. Errors, in this order:
  - malformed params: `-32602`;
  - no `"io.modelcontextprotocol/events"` in that request's client-capability
    `extensions`: `-32021`, with `data.requiredCapabilities`;
  - an unknown event name: `-32023` (`NotFound`), with `data:{kind:"event"}`;
  - other arguments: `-32602`. A workspace that cannot be resolved is `-32602` with
    `data:{code:"workspace_selection_failed",reason,retryable}`. Resolving it is read-only:
    it writes no marker, attaches nothing to the session and runs no Git;
  - a ninth open stream on one connection: `-32025` (`ResourceExhausted`), with
    `data:{limit:"subscriptions",max:8}`.

  `cursor` is accepted and ignored: every type is emit-only, so delivery always starts
  from now. `maxAgeMs` is ignored. An open stream stays pending until it is cancelled or
  the connection ends. It doesn't count toward the 16 non-call or 4 call limits, and it
  has no deadline. A stream whose registration is still running counts toward the limit of
  eight until that registration ends, even after a cancel. Interest is inserted by the
  session only after the decision point that settles a cancel, so a cancelled stream never
  subscribes and never asks the checkout's owner for a reading.
- **Delivery.** `notifications/events/active {cursor:null, truncated:false, heartbeatMs}`
  confirms a stream; then `notifications/events/event`, and
  `notifications/events/heartbeat {cursor:null}` after each granted interval without
  another message. The grant is the client's `heartbeatMs` clamped to 10–300 s, default
  30 s. Each message carries `_meta["io.modelcontextprotocol/subscriptionId"]`, the
  client's `events/stream` ID. Each line is at most 4,096 bytes: a deviations event moves
  rule rows into `omittedRules` until it fits, and an event that still cannot fit is sent
  as `notifications/events/error` with message `EventTooLarge`. A cancel settled at the
  decision point suppresses everything after it for that stream; a cancelled stream gets
  no final result.
- **Events.** Each occurrence is `{eventId, name, timestamp, data, cursor:null}`;
  `timestamp` is when the checkout's event owner observed the change. Every `data` has
  `workspace` (the verified root) and a `basis`.
  - `evidence.fresh`: a language's read state at the published head became `fresh`
    (describe's row is `available` with `freshness:"fresh"`, no document is pending and no
    automatic re-run label applies) after the subscription's last delivery. `data` adds
    `language`, `producerId` and `previous` (`catchingUp`, `possiblyStale`, `stale`,
    `needsReimport` or `unavailable`). `eventId` is `fresh:<generation>:<revision>:<language>`.
  - `rules.deviations_changed`: the head's published Architecture core, under the same
    rules file as the previous one, has new or fixed deviating instances (an unfiltered
    check's `instances`). `data` adds `fromBasis`, `newCount`, `fixedCount`, `deviating`,
    `coalesced` (the publications summed), `complete`, `repositoryData:{byRule:[{ruleId,
    new, fixed}]}` (at most 20 rows, IDs over 128 bytes counted, not listed) and
    `omittedRules`. A rules file that is edited, added or removed resets the baseline and
    emits nothing: undelivered earlier changes are dropped and every subscription starts
    again from the reset, so no event sums counts across two rules files. Each
    checkout keeps the last 8 changes; a subscription that fell further behind gets
    `complete:false`, null counts and `fromBasis`, and no rows.
  - `producer.attention_needed`: a producer's published automatic re-run state entered a
    new `failed`, `needsApproval` or `invalidConfig` episode (state, reason, last run). A
    configuration file invalid as a whole is one row with `producer:null`. Failed manual
    runs never fire it. `data` adds `producer`, `state`, `reason`, `lastRunId` and
    `languages`.
- **Coalescing.** Nothing is queued per event. Each subscription derives its pending
  events from the checkout's published event state against its own baseline when its
  connection delivers, so a burst of publications is one event per language, one
  deviations event, and one per attention episode, and a slow client never holds the
  owner.
- **Relay.** `trellis mcp` forwards a stream like any other request and writes the
  daemon's notifications for it while it is open. When the daemon connection is lost,
  whether its reader reports it, a write on it fails or a reply on it is overdue, every
  stream forwarded on it takes the same transition. The relay writes
  `notifications/events/error {message:"daemon_unavailable", data:{retryable:true}}`,
  since events may have been missed, then reopens the stream once
  on the next connection. If that fails, the stream ends with the JSON-RPC error a failed
  forward gets. Notifications have their own bound: a stream holds at most 16 the client
  has not yet taken. Later ones are dropped, and the stream gets one
  `notifications/events/error {message:"events_dropped", data:{retryable:true}}` after its
  backlog. They never count toward the relay's cap on undecided outcomes, so a queued cancel
  is always read. The relay buffers at most 64 daemon frames; beyond that the daemon's
  writes wait.
- **Origin.** Each active checkout runtime has one event owner. It sleeps on its own wake,
  a sticky flag in the pattern of Decision 0009 §8, which three owner-published signals
  ring: every bump of the runtime's state signal, the automatic re-run owner when a
  published status changes its state, reason or last run, and a new subscription waiting
  for its first reading. Its 60 s wait is a liveness backstop only. It never bumps the
  runtime's state signal itself. On each wake it reads, only for the kinds a subscription
  wants:
  - the languages' read states at the head, holding only the background lease automatic
    re-runs use, for the length of the read;
  - the head's already published Architecture core, never asking for one;
  - the automatic re-run owner's published statuses.

  Subscribing registers interest only: it never activates a checkout, and events flow
  while the checkout's runtime is active. A checkout's event state is kept only while its
  runtime is active or a stream on it is open. Each event type's interest lasts from its
  first open stream to its last cancel. A reading is committed only within the span of
  interest it was sampled in, so a reading that finishes after the last stream was
  cancelled, or after a new stream replaced it, restores nothing and is no new stream's
  baseline.
- **Content.** Payloads contain no source text. Repository-authored strings appear only
  under `repositoryData`, which the payload schema labels untrusted data.
- **Read-only.** Events report published state. Producing or receiving one never starts,
  approves, retries or cancels a producer, enqueues work, writes the index, takes an
  admission lease or activates a checkout. T09's "the MCP server never starts a producer"
  holds unchanged.
- **Unchanged:** the twelve tools and their catalog, `toolVersion`, every bound, and the
  output of a session that opens no stream, apart from the `server/discover` capability.
  The private relay protocol identity changes (`trellis-mcp-relay-v2`, which also hashes
  the event list), so an older relay gets `mcp_restart_required`.

The protocol error table's `-32021` row ("reserved ... (none here)") is superseded for
`events/stream`. Claude Code's channels (`claude/channel`) are not part of this
amendment; they are a separate follow-up, #1460.
