# Decision 0009: one event-driven worker per checkout

- **Status:** owner-approved for provisional implementation, 2026-10-14. Ratified when PR #139 merges. It governs #138, implemented in that PR. See [Approval](#approval).
- **What it amends:**
  - Decision 0008 §1 and §3: the name "H" becomes **startup reconciliation**, and its owner becomes the checkout worker;
  - Decision 0007 §3: release mechanics. The 15- and 30-minute policies are unchanged;
  - `../../mcp-readonly-pilot-contract.md`: the protocol table, envelopes, admission, limits, precedence and the relay decision point. That document is amended in the same change.
- **What it leaves unchanged:**
  - Decision 0008's single writer, its recovery order (open queue → settle old-root requests with a confirmed COMMIT → startup reconciliation → FIFO), its crash guarantees and its read rules (§4);
  - FIFO order and the Q2→watcher→Q1 gate;
  - the causal meaning of the `H_READY` and `WATCH_ACK` witness events, whatever their names become;
  - prior-head read eligibility;
  - pins, retention, and GC eligibility and its use-lock protection (Decisions 0006 §2 and 0008 §2);
  - validated-head admission for other readers, including public `source_at`. W5 has the narrow selected raw-source exception in §3. *(Amended 2026-10-23, #261: selected-document read attestation is removed; readers trust the published index and schedule a re-index on corruption.)*
- **Compatibility:** none needed (pre-release).

> **Summary (not part of the contract).** Gives each active checkout one worker thread, woken by events, with a periodic inventory as a backstop.
> - Only that worker claims requests, reconciles, publishes and retires the checkout. Senders record their work first, then wake it.
> - Section 7's no-queue MCP limit was replaced by a per-connection queue; [amendment #1704](../../amendments/0009-checkout-worker/1704-expand-call-queue.md) has the current limits.
> - Later amendments apply; they are linked at the rule or written into the page.
> The rules below win.

**Contents**
- [Background](#background)
- [Decision](#decision)
- [Owner rulings (2026-10-14)](#owner-rulings-2026-10-14)
- [Approval](#approval)
- [Consequences](#consequences)
- [Amendment: native completion and bounded derived semantic units (#620)](#amendment-native-completion-and-bounded-derived-semantic-units-620)
- [Amendment: automatic producer re-runs (#660)](#amendment-automatic-producer-re-runs-660)
- [Amendment: explicit daemon stop (#1293)](#amendment-explicit-daemon-stop-1293)

## Background

Inside the daemon, a checkout's work is coordinated by several actors that poll and probe each other's locks:
- a 20 ms queue tick and a 20 ms maintenance tick;
- a separate startup-reconciliation task that can race the queue tick's own reconciliation path;
- a registry that retires runtimes by `try_lock` on the ticks' lanes;
- `serve`, which retires and replaces a CLI-activated runtime and waits on its accepted work;
- CLI waits that poll `requests.db`;
- a 250 ms lifecycle poll that does SQLite work under the registry lock.

#138 inventories 25 such sites. #122's intermittent failures (the serve stall, release starvation, health samples) trace back to them. The MCP relay also forwards one call at a time with an unbounded wait before daemon admission, so the contract's concurrency and deadline rules don't hold for agent clients.

## Decision

### 1. Worker authority

Each active checkout runtime has **one worker**, a dedicated thread. It is the only actor that does any of the following for that runtime:
- startup reconciliation (formerly "H");
- old-root request settlement and every other recovery path;
- index publication, FIFO claims and request completion;
- watcher reconciliation and periodic inventory;
- retention and GC units;
- retirement.

No handler, registry operation or test path publishes, claims or reconciles outside the worker. Tests drive it through a synchronous single-step entry point that runs the same code.

### 2. Runtime states

`Activating → Reconciling{attempt} → Ready(session) → RetireRequested{cutoff} → Closing → Retired`

`RootLost` is reachable from `Reconciling`, `Ready` and `RetireRequested`.

**Readers in each state:**

| State | Reads | New work |
| --- | --- | --- |
| `Activating` | `index_not_ready` until the queue is open | Enqueue accepted durably; claimed only after startup reconciliation. A daemon runtime leaves this state at activation. A standalone test scheduler, which has no registry, starts startup reconciliation when work is accepted |
| `Reconciling` | Last validated head, `catchingUp:true`; `index_not_ready` if there is none | Enqueued; FIFO held |
| `Ready` | Current validated head | Claimed in FIFO order |
| `RetireRequested` | Last validated head | Reattach, a new read lease, or an enqueue cancels the retirement (§5) |
| `Closing`, `Retired` | Not admitted on this runtime. The caller waits for the `Retired` event and activates a fresh runtime | Goes to the fresh runtime |
| `RootLost` | `root_changed`; old-root evidence is never served | Accepted requests are settled `root_changed` |

**Transitions:**

| Transition | Owner | Trigger |
| --- | --- | --- |
| `Activating → Reconciling` | registry | The queue is opened and prepared at activation |
| `Reconciling → Ready` | worker | Startup reconciliation commits a validated head, or confirms that the validated head is unchanged without publishing (amended 2026-10-20) |
| `Reconciling → Reconciling{attempt+1}` | worker | Failure; retried after backoff (250 ms doubling, at most 30 s) |
| `Ready → Reconciling` | worker | Writer session lost, recreate pending, or a non-retryable drain failure |
| `Ready → RetireRequested{cutoff}` | registry, then worker | Release due (§5), and not declined |
| `RetireRequested → Ready` | registry or enqueue gate | Reattach, a new read lease, or an enqueue; atomic under the state lock (§5) |
| `RetireRequested → Closing` | worker | Linearization point: the cutoff work is done and irreversible close begins |
| `Closing → Retired` | worker | Watcher released (no authority; native teardown may still run, see §5), session, SQLite witnesses and use locks closed |
| `Reconciling`/`Ready`/`RetireRequested` → `RootLost` | worker | The root is missing, or the path now has a different `(device, inode)`, **and** the old-root settlement COMMIT is confirmed. Until then the runtime stays in its state, keeps its session and watcher, and makes no other progress. Its reads already fail `root_changed` at the root check. After an ambiguous outcome (busy, I/O error at COMMIT), the worker retries settlement at each boundary until a re-read confirms the terminal rows |
| `RootLost → Closing` | worker | Immediately after settlement |
| `Retired` → removed | registry | On the worker's `Retired` event |

**Persistent recovery failure (#401):** After five non-contention startup or recreation failures in one reconciliation run, the worker confirms terminal failure of queued requests for its captured root, using `recovery_blocked: <reason>`. Running and terminal requests are unchanged. CLI status reports the blocker. Contention consumes no failure allowance. Background retries keep the same backoff (250 ms, 500 ms, 1 s, 2 s, then doubling to a 30 s cap); absent a new enqueue, the fifth immediate-failure attempt is no earlier than 3.75 s after the first. An ordinary wake cannot bypass the published retry deadline; the existing enqueue policy may request an immediate attempt. Successful reconciliation clears the blocker and allowance so new requests can run. If queue disposition cannot be confirmed, the worker retains it and retries confirmation before startup can succeed. A wake follows confirmed queue disposition, including an empty retry after an earlier uncertain outcome.

**Recovery from a live root replacement** (Decision 0008 §3) completes through a **fresh runtime**. The old runtime settles its old-root requests, then closes. The next attach or durable enqueue for the path activates the replacement root as a new runtime. That runtime repeats Decision 0008 §3 from the queue open: settle any remaining foreign-root rows, run startup reconciliation, then claim FIFO. A runtime is never re-pointed at a different root.

**Missing index directory (#130, 2026-10-23):** If the worker proves that the activated checkout's exact cache index directory is gone (`NotFound`), that runtime closes without reopening or recreating its queue. This is not a successful drain or a confirmed settlement COMMIT: the queue itself has been removed. The worker rechecks absence at the `Closing` transition, under the runtime state lock and enqueue closing gate, with no admitted read leases or enqueues in flight. Other queue errors, a missing queue file alone, and storage contention do not authorize this exception. Root loss with a surviving index directory still requires the normal confirmed settlement COMMIT. Activation alone provisions the index directory and its use lock; writer and spool admission on an active Store require existing topology. Closing for this loss wakes terminal-request waiters so they re-read and receive a typed error, without claiming a terminal COMMIT. A fresh runtime recovers on the next activation; client attachment and the 15/30-minute idle clocks are unchanged.

The state sits behind one mutex shared by the registry, the enqueue gate and the worker, and is published through a `watch` channel.

### 3. Published status is advisory, never authority

Readers use the published snapshot for **status only**: state, `catchingUp`, FIFO pending, accepted versus acknowledged watcher generation, watcher health, and last error.
- **Reads** still go through validated-head admission, with the root checked before and after materializing. Other readers, including public `source_at`, trust the published native, graph and class rows without re-attesting them against source (owner ruling 2026-10-23, #261); a stored row that does not decode is corruption and schedules a rebuild. For MCP W5 `trellis_read_source` only, the selected EvidenceResponse instead verifies the selected path/document-version identity and the full cached raw BLOB byte length and SHA-256 against its selected row before LF slicing or decoding; it strictly decodes only the requested UTF-8 slice. It does not check native, graph or class witnesses, which attest semantic evidence rather than these returned source bytes. An invalid selected slice returns `unsupported_encoding` without data or repair; invalid bytes outside it do not fail a valid slice. A stored BLOB whose length or SHA-256 disagrees with its recorded values returns `store_unavailable` and schedules a rebuild, as `source_at` does (owner ruling, #152); no reparse is added, and decoding never triggers it. W5 never reads source from disk. This exception does not change capture, publication or index-validation checks.
- **Old-root settlement** still requires a confirmed terminal COMMIT.
- **`requests.db`** remains the record of every request outcome.

The snapshot replaces lock probing as information. It never replaces the checks above. A runtime keeps read access to its last validated head until it enters `Closing`.

### 4. Priority at each worker boundary

The worker runs one unit at a time. Before each unit, it picks the highest class that has work:
1. **Startup reconciliation**, while `Reconciling`. Old-root settlement while `RootLost`. FIFO is held until a validated head commits or is confirmed unchanged.
2. **Accepted FIFO and watcher work**, interleaved exactly as today: one FIFO row, then the watcher gate. Watcher work runs when the FIFO is empty or a row just completed.
   - **In `RetireRequested`**, watcher intent **through the cutoff** gets one attempt before retirement (§5). Changes after the cutoff don't outrank retirement and can't delay it.
3. **Retirement**, while `RetireRequested`.
4. **Maintenance and GC**, chunked. Each unit yields at its next safe point when a higher class has work; it reads the worker's own pending flags and the publication gate's published waiting count. GC of other, inactive checkouts' indexes is a maintenance unit too. Its eligibility and use-lock protection are unchanged: a runtime's index keeps its use lock until that runtime has finished `Closing`.

Units are never preempted mid-way. Accepted work is never cancelled to make room for lower classes.

`WATCH_ACK` acknowledges a generation only after a verified capture that covers it. After a change of options, it acknowledges only after the full inventory for the new options completes.

### 5. Retirement

**When a release is due** (Decision 0007 §3 policy), the registry asks the worker to retire. The request is **declined**, and the runtime stays `Ready`, while any of these hold:
- a FIFO row is queued or running;
- startup reconciliation is running (not when a failed attempt is waiting out its backoff: an idle checkout whose startup keeps failing may retire, and the next client starts over), or old-root settlement is pending;
- a read lease is held.

Accepted FIFO work and its Q2→watcher→Q1 gate are never skipped.

**When accepted**, under the state lock, the worker stamps the **cutoff**: the watcher's accepted generation at that moment. It then:
1. makes one forced attempt at watcher intent up to the cutoff, if any is unacknowledged. Its outcome, including a capture invalidated by later changes, never holds the retirement: the next activation's startup reconciliation captures whatever it missed;
2. takes the state lock again, and enters `Closing` only if the state is still `RetireRequested`;
3. releases the watcher, then closes the session, the SQLite witnesses and the use locks;
4. publishes `Retired`.

**Releasing a watcher** (amended 2026-10-15). A released watcher has no authority over the checkout: once the release returns, its callbacks do nothing (no health, no events, no wakes); a callback already past its check when the release starts finishes first. Its native teardown runs on a background reaper, because a native library's shutdown is not relied on to complete: notify's macOS FSEvents stop can be lost and never return. Every native watcher holds a slot from before its creation until its teardown returns, active or not, including one whose setup failed, so a lost stop strands at most the watchers that hold slots. At most **68** slots exist per daemon, so **up to 68 watchers can be stranded** if every teardown hangs; there is no separate limit of 4 stranded (one per active checkout, 64, plus 4 for replacement and stuck teardown); at that limit no new native watcher is created, and a checkout without one reports degraded watcher health and finds changes through the periodic full inventory (60 s). A watcher whose setup fails is released the same way.

**Degraded mode** (owner ruling, 2026-10-15). A checkout that cannot obtain a native watcher, because registration fails or the 68-slot budget is full, is a scoped exception: it exposes degraded watcher health and relies on the existing 60-second periodic full inventory. Its convergence and its parity with a full rebuild are reported separately. It is never claimed to meet the normal watcher latency targets, and no timer-to-publication guarantee is made for it. The Stage 3 watcher gate is unchanged: medium p95 ≤ 2 s and large p95 ≤ 5 s over the required 20 + 20 samples of **healthy native watching**, on the pinned final head and the quiet reference host. If watching degrades during a series, that series is invalid and is restarted once watching is healthy; degraded samples are never dropped to improve p95. The health bit is a snapshot and can return to healthy between checks, so the measurement reads a witness instead. The daemon's `trellis status` carries `watcher: {epoch, native, degraded, degradations}`, read synchronously from the checkout's watcher health. `epoch` advances with each new watcher; `native` is set once that watcher's native setup succeeds; `degradations` counts every transition to degraded, across all epochs, and is counted before the transition is published. A series starts only on a native, non-degraded reading. It is invalid unless the reading after every sample equals that baseline, so a new epoch or a degradation since the series began invalidates it even if health reads healthy again. The summary recomputes this from the recorded readings and counts no sample without them.

*Amended by [#1387: typed degraded reasons and the open-file limit under notify 9](../../amendments/0009-checkout-worker/1387-notify-9-degraded-reason.md).*

**Linearization.** Reattach, a new read lease and a durable enqueue all take the same state lock:
- **Before `Closing`:** they cancel the retirement, the runtime returns to `Ready`, and its resources are still live.
- **From `Closing` on:** they don't touch this runtime. They wait for its `Retired` event, which is bounded by the close, and then use a fresh runtime.

A half-closed runtime is never revived.

An enqueue through any `Store` counts as in flight from before its transaction until after its wake, so one that committed before `Closing` cancels the retirement even if its wake has not run. An enqueue that starts after `Closing` is durable and waits for the checkout's next activation. In-process clients always enqueue through the runtime's admission gate, which refuses from `Closing` on, so this applies only to direct `Store` use.

A runtime closed for root loss does not keep a verified replacement root from attaching, even while its stale clients stay connected. They keep getting `root_changed`.

**Changes after the cutoff are disposable.** This runtime doesn't reconcile them, and doesn't acknowledge them. Any later activation runs mandatory startup reconciliation, which captures them. So retirement completes under continuous file churn, and nothing accepted is lost.

**Serve never retires a runtime** (§6).

**The lifecycle** is event-driven: client disconnects, browser leases and `Retired` events wake it, and it sleeps until its next policy deadline. It does no SQLite work under the registry lock. Daemon exit still requires every runtime to be removed and no clients.

### 6. In-place serve registration

`serve` registers its browser options on the checkout without retiring its runtime. The daemon's provisioning mutex serializes serve registrations, which is the reservation: no other registration can start until this one finishes. One registry guard then covers, in order:

1. **Conflict check.** A *different* existing registration conflicts, and nothing changes. A checkout without a registration takes one in place, even while its runtime runs and clients are attached.
2. **Build.** Validate and build the complete browser configuration (source directory, Rust source roots, dependency catalog options, explicit index options) as one immutable value, all or nothing. This is bounded local work (directory opens), done under the guard as activation does. If this is the daemon's first browser registration, bind the listener and load and check the token after the build.
3. **Publish.** In one step under the same guard: record the registration and publish the new configuration version on the live runtime, if there is one. Without a live runtime, the next activation builds from the registration.

**Failure.** A failure at any step publishes nothing and returns the typed error, never success. Failures include a conflicting registration, a build failure, and a listener or token failure. A build failure is detected before any token is minted. The previous configuration stays.

**What the acknowledgement means.** Serve is acknowledged after step 3. That means the listener is ready and the configuration version is published; browser requests from then on use it. The acknowledgement doesn't mean the watcher has switched yet. The worker applies the new index options at its next watcher step, with a fresh full inventory (§4).

**Concurrent operations:**
- Attach and enqueue don't conflict with a registration.
- Each browser request pins one configuration version for its whole duration.
- An accepted request runs with the options recorded with it in `requests.db`.
- If no runtime is live, the next activation uses the published version.

Jev and ACP providers and their ledger opens are retired by the [owner ruling 2026-10-24, #305](https://github.com/SquashMerge/trellis/issues/305#issuecomment-6394175295). Existing provider state remains in place and ignored; the registration, failure and concurrency rules above are unchanged.

### 7. MCP calls

*Amended by [#1599](../../amendments/mcp-readonly-pilot-contract/1599-queue-concurrent-calls.md): The admission, call deadline, and relay timing rules in this section are superseded.*

*Amended by [#1704: Queue calls past the 16-call relay limit](../../amendments/0009-checkout-worker/1704-expand-call-queue.md): Supersedes #1599's per-connection active, waiting, and outstanding-call bounds.*

**Two admission points:**
- **Protocol acceptance:** the relay, or a direct daemon-socket client's session, reads a complete valid `tools/call`. The call's **deadline** (five seconds) starts here.
- **Read admission:** the existing contract step for a resolved checkout. Application fields are validated, then the root is checked, before read admission and again at final eligibility. That ordering is unchanged.

**Order after protocol acceptance:**
1. **Application validation.** This is pure and runs first: an invalid call gets `invalid_request`, even at capacity.
2. **Capacity:**
   - **Per connection:** at most four outstanding calls. A call stops being outstanding once its outcome is written or suppressed. A fifth gets `too_many_requests` at once, without queueing.
   - **Daemon-wide:** at most 16 live call-worker threads. A worker keeps its permit until its thread exits, even after its call has timed out or been cancelled. A refusal for this reason is also `too_many_requests`, which is retryable. So does a failure to start a thread, never a panic.
3. **Workspace selection, then read admission and the read.** These run on the call's worker.
4. **The daemon's send decision**, on the connection's serialized writer. It rechecks, in order:
   1. cancellation;
   2. the deadline;
   3. the selected root's identity.

   An earlier root check on the worker doesn't substitute. A result decided after the deadline becomes `deadline_exceeded`.

Cancellation overrides all unsent outcomes. Otherwise `deadline_exceeded` overrides any outcome not yet decided at the deadline.

**The relay pipelines calls** (owner ruling 2026-10-14):
- **Forwarding:** it forwards each accepted call as it arrives. On the daemon connection it uses its own monotonic request IDs, mapped back to the client's IDs, so a late daemon reply can never match a client ID that was reused after its outcome was written.
- **Cancellation:** a cancel is forwarded to the daemon rather than closing the connection.
- **The client-facing deadline:** the relay enforces the strict reply bound for agents, measured from its own protocol acceptance, so it fires no later than the daemon's. The relay decides each call's outcome by acceptance + 5 s: the daemon's reply if it has arrived, otherwise `deadline_exceeded`.
- **The #127 decision point** applies per client ID to every decided outcome, including the relay's own `deadline_exceeded`: input the client finished writing before the decision is settled first, so a cancel among it suppresses the outcome. The settling wait is bounded and, for a call, ends by its deadline. If it can't settle in time, the outcome is `outcome_unknown`, as the existing rule says.
- **What the bound covers:** the decision. A client that stops reading stdout can delay the write itself.
- **Root checks:** the relay does none. The daemon's send decision is the final root check.
- **Connection loss:** for each outstanding call, the existing rule applies per ID. An interrupted read may be replayed once on the new connection, within its original deadline; otherwise it gets `daemon_unavailable`.
- **Non-tool requests** are forwarded in order. They are refused with `-32000` and `error.data.code:"too_many_requests"` only beyond a bound of 16 outstanding non-call requests per connection.

**Pre-resolution failure shape** (owner ruling 2026-10-14). A `too_many_requests` or `deadline_exceeded` decided **before** read admission sampled `catchingUp` (by the relay, at capacity, or before selection resolved) uses:

`{schemaVersion:1,requestId,error:{code:"too_many_requests"|"deadline_exceeded",message,retryable:true,attemptedWorkspace,currentBasis:null,currentContentHash:null}}`

- It has no `workspace`, `catchingUp` or `reason`.
- `attemptedWorkspace` uses the existing closed, bounded encoding:
  - the selected string, as `{kind:"path",value,utf8Bytes,truncated}`;
  - or, if the selection was omitted, the launch workspace path in the same form.
- An invalid-type or oversized `workspace` never reaches capacity, because validation runs first; it keeps its `invalid_request` shape.

After read admission, `deadline_exceeded` keeps the resolved failure shape.

### 8. Signals carry no truth, and wakes cannot be lost

**Wake.** Each worker has an inbox: one mutex-guarded record with a condition variable, holding:
- a sticky `wake` flag;
- a FIFO of commands: retire, cancel-retire, shutdown.

**Senders.** Every sender updates its durable or sticky condition first, then sets `wake` or pushes its command, then notifies the condition variable:
- watcher events increment the watcher generation, or set overflow;
  *Amended by [#1865: a rules file change only wakes the worker](../../amendments/0009-checkout-worker/1865-rules-file-wake.md): an exception for rules files.*
- enqueues COMMIT their row;
- registrations publish their version.

Setting a flag can't fail, so a burst of hints coalesces into one wake and none is lost. Commands are queued without loss; each command is a one-per-state request, so the queue is bounded. Each command is acknowledged by the published state transition it causes.

**The worker's wait.** It sleeps on the condition variable until `wake` or a command is present, or its next deadline passes:
- the watcher debounce (75 ms quiet, 250 ms maximum);
- the 60 s periodic inventory;
- backoff;
- maintenance cadence.

A watcher event therefore wakes the worker immediately, and the worker computes the event's debounce deadline from the generation it reads. On every wake it re-reads the watcher generation, the overflow flag and the `requests.db` head.

**Request completion.** There is one monotonic **terminal-commit counter per queue identity**, process-wide. It follows the publication gate's pattern: a global map from the queue's root identity to a shared counter.
- **Who increments it:** every terminal writer, through any `Store` instance. That includes the request finish, old-root settlement, foreign-root settlement and the recreate paths. Each increments the counter once per transaction, **after** its COMMIT is confirmed. After an ambiguous COMMIT, the increment comes once a re-read confirms the outcome.
- **How a waiter uses it:**
  1. subscribe, recording the counter;
  2. re-read its row in `requests.db`;
  3. if the row isn't terminal, wait for the counter to change, then re-read.
- **Runtime replacement:** the waiter also watches the runtime state, so `Closing`, `Retired` or `RootLost` wakes it to re-check and re-subscribe on the new runtime.
- **No leaks:** there is no per-ID registration to leak; a waiter that goes away just drops its subscription.
- **Restarts:** a daemon restart ends every waiter. The client's existing `daemon_unavailable` / `outcome_unknown` rules apply, and the row in `requests.db` stays the answer.

**Watcher health** updates carry the watcher's epoch, so a callback from a replaced watcher can't mark the current one degraded.

## Owner rulings (2026-10-14)

1. **Relay pipelining (§7): pipeline.** The relay used to forward one call at a time and queue up to 16 more frames, so calls waited, unbounded, before the daemon admitted them, and four-way concurrency could not happen through a real agent client. Pipelining makes the contract's "four concurrent, fifth refused without queueing" and the deadline-from-acceptance rule hold for agents. The rejected alternative was a serial relay acting as the admission point, which would still run calls one at a time.
2. **Failure shape before resolution (§7): a new pre-resolution shape** carrying `attemptedWorkspace`. The rejected alternative, reporting the launch workspace in the resolved shape, would misattribute a call that explicitly selected another worktree.

## Approval

The owner approved this record on 2026-10-14 **for provisional implementation**: C1–C9 in PR #139 may be built against it, and it is ratified when #139 merges. No separate decision-only merge is required.

Implementation may show that a rule needs to change. The change is then made to this record in the same PR, called out in the PR, and approved by the owner before merge. Implementation never silently departs from the text.

**Amendments approved by the owner (2026-10-14):**
- **§2 (C1):** a lost root keeps its resources until old-root settlement is confirmed, then closes.
- **§§4–5 (C3):** retirement makes one attempt at watcher intent up to the cutoff, and its outcome never holds the retirement. The attempt never captures or acknowledges a generation after the cutoff.
- **§6 (C5):** the provisioning mutex serializes registrations, and the configuration is built under the registry guard, as at activation.
- **§5:** retirement declines while startup reconciliation runs, but not while a failed attempt waits out its backoff.
- **§5:** an enqueue that starts after `Closing` is durable and waits for the next activation; a stale client of a lost root does not block a verified replacement root.

**Amendment approved by the owner (2026-10-15):**
- **§§2, 5:** `Retired` requires the watcher to be released, not its native teardown finished. A released watcher has no authority (its callbacks are inert once the release returns); teardown runs on tracked reapers. The degraded mode's service level is ruled separately (below).
- **§5 (same day, after review):** the bound is a budget of native-watcher slots held from creation until teardown returns, at most 68 per daemon (64 active checkouts plus 4), replacing "at most 4 stranded", which counting only released watchers could not enforce: up to 68 can now be stranded if every teardown hangs. A release waits for a callback already in flight.
- **§5 degraded mode (2026-10-15):** a checkout without a native watcher (registration failure or a full budget) is a scoped exception: degraded health, the 60 s periodic full inventory, convergence and rebuild parity reported separately, no latency claim. Stage 3 counts only healthy native watching; a series during which watching degrades is invalid and restarted, never trimmed.

**Amendment approved by the owner (2026-10-20, #199 R-3/S-4):**
- **§§2, 4:** when startup reconciliation's capture is unchanged against the selected head, as defined in [Decision 0006's 2026-10-20 amendment](0006-revision-retention-and-index-gc.md#amendment-2026-10-20-no-revision-for-an-unchanged-capture), it publishes no new revision. It attests the existing head for the new writer incarnation, and `Reconciling → Ready` follows as after a commit. Startup reconciliation itself, the recovery order, FIFO order and the Q2→watcher→Q1 gate are otherwise unchanged; a no-op FIFO row completes `done` at the current head.

## Consequences

- **What goes away:** the polling ticks, lane mutexes, lock-probe priority checks, the registry's `try_lock` release, serve's replacement wait, the CLI's request polling, and the relay's serial queue.
- **Retirement can't starve, and can't revive a closed runtime.**
- **Serve answers without waiting** for index work.
- **MCP concurrency** is real, and agents get a strict, deadline-bounded decision.
- **Tests** await events and worker pause points instead of sampling lock state; functional tests assert no speed.
- **Checklist:** #138's inventory is ticked off item by item in #139.

## Amendment: native completion and bounded derived semantic units (#620)

[Owner-approved 2026-11-03](https://github.com/SquashMerge/trellis/issues/620#issuecomment-6610642350): a validated native N publication completes native startup reconciliation, an ordinary native-index request and its covered watcher generation. `H_READY` and `WATCH_ACK` keep their verified capture/root/order meaning; neither claims semantic completion. Explicit semantic-import requests remain running until their semantic commit. Recovery still opens the queue, confirms old-root terminal settlement, reconciles startup and only then claims FIFO; FIFO → watcher → FIFO order is unchanged.

The same checkout worker owns retained semantic catch-up as **lowest-priority resumable bounded units**, below accepted FIFO and watcher work. There is no second publisher. It retains at most one current target with disk staging/cursor state, closes main-index read snapshots before yielding and returns to owning work selection between units. A cancellation check within a monolithic join is not such a yield. Completion uses owner-published signals, not a timer or a failed lock probe.

*Amended by [#2109: the catch-up goes before retention](../../amendments/0009-checkout-worker/2109-catch-up-before-retention.md).*

N and the durable pending target/selected raw IDs commit together. The worker checks root, exact head, native Revision, target and inputs on resume and at S commit. New native work replaces the target and discards only obsolete staging; operation cleanup cannot clear a successor target. Intervening semantic-only pin movement fails exact-head CAS too: re-read the marker; dispose an already fulfilled stage or restage against the current pin for the same native target. Never overwrite an explicit import. S commits semantic rows, a new paired index pin and exact-target clearance atomically, with N’s native Revision retained. Crash recovery rebuilds disposable staging from the durable validated inputs.

Published status remains catching up while semantic work remains. Per-document read states distinguish older-basis evidence from actual pending documents under the [projection addendum](../native-first-delete-design.md#addendum--approved-older-basis-projection-2026-11-03). This scheduling amendment does not change retention/retirement policy, immutable pins, root checks or bounded storage-contention handling.

**Unit slices.** One S unit runs bounded continuation steps inside one coherent read snapshot for at most 50 ms, and the cooperative unit rechecks priority, cancellation and the queue between steps; it then returns to worker selection. No snapshot survives a return to selection, so accepted foreground work waits at most one slice.

## Amendment: automatic producer re-runs (#660)

[Accepted by the owner 2026-11-08 (#660, D1–D11)](https://github.com/SquashMerge/trellis/issues/660); the details are owner-delegated decisions following the accepted design (approved 2026-11-10 at Gate 2 under the owner's delegation for #660). The checkout's `AutoRunOwner` ([local topology T09](../../local-topology.md#automatic-producer-re-runs-660)) is a consumer of the worker's published state, not a worker authority:
- **Not a worker class.** It is not a lane, a priority class or a second publisher, and it claims no FIFO row. The worker-authority rules of §1 are unchanged.
- **Decides on every wake, from published state.** It decides on every state-signal wake from the published head, phase and pending-intent state (§3), never from a sampled lock, and rechecks at the owning transition: immediately before every start it re-reads the live head.
- **At most one launch in flight.** It has at most one launch in flight, and starts through the existing producer owner and slot.
- **Lease only while a run is active.** It holds a `background_lease` only while a run is active (D9), so an idle owner never keeps a runtime alive.
- **Schedules only in `Ready`.** `RetireRequested` drops the schedule (D9); the next activation re-evaluates.

The FIFO, watcher and retirement order is unchanged. §8 gains two senders of the state signal, each of which updates its durable condition first: the registry after every manual producer run returns, and the owner's run thread after it stores an outcome. The owner's shutdown also bumps the signal once, after setting its closed flag, so its decider exits at the next wake. Lease changes still do not bump the signal. The owner's 60 s wait is a liveness backstop only.

## Amendment: explicit daemon stop (#1293)

[Owner ruling 2026-11-26](https://github.com/SquashMerge/trellis/issues/1293): an explicit `trellis daemon stop` cancels accepted work at its next safe boundary instead of draining it. The registry sends each worker the inbox's **shutdown** command (§8): a sticky stop flag, then a wake. The worker's own startup reconciliation, FIFO and watcher captures observe it at their cancellation checks, before any publication, and the worker closes the runtime at its next step boundary without §5's declines. Queued and claimed rows stay durable for the next activation's verified reclaim (Decision 0008 §3); nothing publishes after the flag is observed, a terminal row never moves backwards, and the cancelled attempt is not a startup failure. Idle release (§5) and §4's rule that accepted work is never cancelled to make room for lower classes are unchanged. The contract text is in [local topology T03](../../local-topology.md#leader).
