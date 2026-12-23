# Amendment (#1420): resident producer servers

- **Issue:** [#1420](https://github.com/SquashMerge/trellis/issues/1420)
- **Owner ruling:** approved as designed, including the four recommendations: a server outlives the superseded run that started it; no daemon-wide server cap; no manual `producer resident stop` command (`resident = false` takes effect within the 60 s backstop); the back-off is capped at 30 min with no terminal failed state (owner, 2026-11-30; recorded on [#1420](https://github.com/SquashMerge/trellis/issues/1420))
- **Date:** 2026-11-30
- **Ratification:** Ratified by the owner on 2026-11-30.
- **Amends:** [T09 — Semantic producer orchestration (#21)](../../local-topology.md#t09--semantic-producer-orchestration-21), [Automatic producer re-runs (#660)](../../local-topology.md#automatic-producer-re-runs-660), [T02 — Locations and store responsibilities](../../local-topology.md#t02--locations-and-store-responsibilities)

**Exception.** T09's exception for automatic re-runs also covers a *resident server*: a
producer process that an opted-in, approved automatic run starts and keeps for later
automatic runs of the same producer. Nothing else starts one: not daemon launch, runtime
activation, the watcher, the MCP server, the browser server, pickup or a manual
`producer run`, which stays a batch run.

**Owner.** Each checkout runtime has one `ResidentOwner`, created and stopped with the
runtime. It holds at most one server per producer that has a resident profile row, and it
alone starts, samples, signals and stops them. Only an automatic run that holds the
producer slot acquires a server, and only the `AutoRunOwner` decides which servers are
retained.

**Opt-in.** `[auto.<producer>]` gains two closed keys:
- `resident`, a boolean, default `false`;
- `residentIdleSecs`, an integer, default 600, bound 60 to 86400. A value out of range is
  rejected, never clamped: the file is `invalidConfig` with reason
  `producers.toml residentIdleSecs out of range`.

`resident = true` without `enabled = true`, or for a producer with no resident row, makes
the file `invalidConfig` with reason `producers.toml resident unsupported`.

**Approval and trust.** A server needs the producer's valid approval record (D2, D3). It is
started from the acquiring run's plan, recomputed at the head and checked against
`templateSha256`, and it inherits that run's trust profile, executable, environment and
limits. `rust-analyzer` has no restricted row, so its server is trusted only. A server is
keyed by the SHA-256 of `{templateSha256, trustProfile, argv, env}`. An acquisition under
another key stops the live server and starts a new one.

**Process control.** Servers are spawned in the same place as producers, under the same
group, environment, leader-holding and termination rules (T09 Bounds). Their working
directory is a private worktree under `<producer state>/resident/<producer>/<serverId>/`,
materialized from the acquiring run's captured revision. A server reads no live
workspace. A resident row must exit when its stdin closes.

**Slot and runs.** A server holds neither the producer slot nor an admission lease. Each
use of a server is part of an ordinary automatic run, which does hold them. The strict
basis rule, supersession (D5), manual preemption (D6), the failure back-off (D8) and
retention apply unchanged.
- **Superseded run:** a server started by a superseded run is kept, and its warm-up
  continues.
- **Run cancelled mid-use:** the server is stopped, and that stop is not a failure.

**Bounds.**
- **Memory:** the group's resident set is sampled every 500 ms against the approval's
  memory limit. A breach stops the server with `limit_exceeded: producer memory`.
  *Amended by [#1840: the reason names the bound and the option](1840-producer-memory-default.md#a-server-stopped-at-its-bound).*
- **Timeout:** the run's timeout bounds a use and the ready wait, never a server's life.
- **Idle shutdown:** a server unused for `residentIdleSecs` is stopped.
- **Other stops:** a server is also stopped when `resident` is turned off, the
  configuration turns invalid or the approval stops being valid (at the `AutoRunOwner`'s
  next evaluation, within its 60 s backstop), and on retirement, closing or root loss. A
  server never keeps a runtime alive. There is no manual stop command and no daemon-wide
  server cap.

**Failures and back-off.** A failure is an exit the owner didn't request, a memory breach,
a failed start, or a failed or timed-out ready handshake or use.
- **Restart:** a failed server is restarted only by a later acquisition. That acquisition
  waits until 10 s × 2^(n−1) have passed since the failure, at most 30 min, where n
  counts the producer's consecutive failures. A completed use resets n. There is no
  terminal failed state. The count lives for the runtime's lifetime.
- **Gates:** the D7 battery and load gates are checked at every server start.
- **Crash recovery:** after a daemon crash, the next activation never signals a
  leftover's group (#624). It removes a leftover directory only with proof that no server
  of it can be running: no `server.json` (nothing was recorded or started), a record still
  `preparing` that names no group (nothing was spawned), or a `running` or `abandoned`
  record whose positive group ID no process has. A live group's `running` record is marked
  `abandoned` and kept. Every other record is kept with its worktree and its group is never
  probed: one that cannot be read or does not parse, an unknown state, a group named before
  a spawn or none named after one, or a group ID that is not positive.

**Processes.** A server is not a Trellis process. It opens no Trellis state, lock or
socket, and publishes only through its run's FIFO import. Per active checkout runtime
there is at most one server per resident-capable producer, beside at most one producer in
the slot.

**Status.** Each producer in `producer status` carries `resident`:
`{enabled, state, reason, serverId, processId, startedAt, lastUsedAt, idleStopAt,
rssBytes, peakRssBytes, memoryLimitBytes, consecutiveFailures, nextStartAt, lastExit}`.
- `state` is one of `off`, `invalidConfig`, `needsApproval`, `stopped`, `starting`,
  `ready`, `busy` or `backoff`.
- `lastExit` is `{at, reason, exit, groupStatus, stderrLines}` or null.
- Times are epoch milliseconds or null.

**T02.** The producer-state folder also holds `resident/<producer>/<serverId>/` (with
`server.json`, the worktree, `home/`, `tmp/` and the server's log). `server.json` records
the server's state (`preparing`, `spawning`, `running` or `abandoned`) and, once spawned,
its group. When a server stops, its directory is removed only if its group is proven
empty; otherwise the record and worktree stay for the activation sweep above. Each level
(`resident/`, `resident/<producer>/` and the server's directory) follows the rule for every
producer-state level: created lazily, 0700, owned by the current user and never a symlink.
Unsafe state is refused with `invalid_request: unsafe producer state`, never repaired, and
nothing below it is read, written or removed. The run sweep never touches these
directories; GC removes them with the folder.
