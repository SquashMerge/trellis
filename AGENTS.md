# Working in Trellis

## How Trellis is used

Trellis is a local developer tool. One developer runs it on their own machine, across a few checkouts. A checkout has at most **2–3 Trellis processes** at once: the daemon (the only index writer and the file watcher, which also serves the browser), plus one CLI or MCP session. It is not a server and not multi-user, and it listens on loopback only. Don't design or test for heavy concurrency or many simultaneous clients.

Trellis is pre-release, so there is **no backward compatibility**. Old or intermediate formats of **disposable derived state** (the indexes) are recreated where their contract permits it, never migrated or specially handled. Durable state, such as saved views, notes and the request queue, follows its own contract in `docs/local-topology.md`.

## Threat model: build and review to it, not beyond it

The threat model is [`docs/local-topology.md` § T00](docs/local-topology.md#t00--threat-model). It defines what every Stage 2–4 implementation and review must defend against. A review finding outside T00 is not a blocker; at most it's a note.

Nobody is attacking Trellis from inside the user's own account. A process running as the same user can already change the source, the binary and the configuration, so defenses against it add no security.

Do not add, and do not ask for:

- Signing, MACs, re-authentication or tamper detection on Trellis's own state (`index.db`, `requests.db`, the fact cache, locks, markers) against a same-user process.
- Defenses against hostile same-user replacement of filesystem ancestors (see T02).
- New per-field read-side size caps beyond the existing request and response bounds, or new re-validation of stored rows against captured source on read.

T00 removes these as *requirements*. It doesn't license removing checks that already exist; changing those is an owner decision. (By owner decision, #261, selected reads no longer re-attest stored rows against source: they trust what the indexer validated and published, and corruption found on read schedules a re-index.)

Do handle, as T00 requires:

- **Untrusted repository content:** bounded parsing that never crashes the process.
- **Untrusted callers** of the daemon, browser API and MCP server: authenticated where the contract says so, bounded and validated.
- **Ordinary faults:** crashes, power loss, partial writes, full disks, I/O errors, concurrent Trellis processes, and races with edits and `git checkout`.
- **Accidental corruption:** typed corrupt failures, never partial results.

If an acceptance criterion or a ratified decision explicitly requires a defense, build it, even if T00 doesn't. Otherwise, a proposed hardening that cites an attacker T00 excludes is out of scope; say so instead of building it.

## Concurrency is a correctness concern, not a security one

Races between Trellis's own processes are in scope as ordinary faults. Fix them as product defects (SQLite busy handling, ordering, reconciliation), not as adversarial input. Lessons from #67:

- **Never close a separate file handle on a live SQLite file.** On POSIX, `close()` on any descriptor drops all of the process's locks on that file, including SQLite's own.
- **Contention is typed and retried.** It becomes `storage_busy` with a bounded wait and retry. It is never a raw SQLite error, and never a failed or undone request. A terminal request row never moves backwards.
- **No panicking `eprintln!` in long-running daemon loops.** Use writes that ignore errors, so a closed stderr can't stop the loop.

### In-process coordination: owners and signals

For new or changed daemon coordination, prefer one owner for each mutable workflow. Callers submit work and observe published state; preserve the ratified H, FIFO and watcher order. Use signals for in-process completion and hooks for test ordering. A timeout is a liveness backstop, not proof of completion.

A failed `try_lock` permits conservative deferral and typed retry, but proves nothing about pending work or its owner. Recheck decisions at the owning transition; do not act on an incoherent combination of sampled flags. Do not await an actor while holding a registry or other lock that actor needs.

Clean up operation-scoped requests on every exit, including dropped futures, without clearing a successor's state. Keep periodic reconciliation and bounded external-contention retries. Explain any new polling or `try_lock`-based cross-component decision that cannot use an owner-published signal.

## Building and testing proportionately

- Build the simplest design that meets the acceptance criteria, and no mechanism beyond them.
- Trust what Trellis itself wrote and validated. Never validate data that's about to be discarded or rebuilt.
- **When a change would break existing behavior,** decide what kind of rule that behavior is:
  - **Correctness rules** are always kept. Examples: nothing unvalidated reaches the index; publication is atomic; failures are typed and never partial.
  - **Stability rules** are kept when they're cheap. Examples: the same input gives the same output and the same error; byte-identical results.
  - **Any other invariant** is kept only if it actually helps something and is worth what it costs. Examples: exact error precedence between phases, ordering left over from older sequential code. Being pinned by code or tests alone doesn't qualify it. Rewrite the tests that pin a dropped invariant.

  Ratified contract and decision text, explicit owner rulings and acceptance criteria still bind until the owner amends them.
- Test each distinct required behavior, at normal size. One acceptance criterion may need several tests, for example one per failure path. Use production-size data only when a criterion requires it.
- **Concurrency tests:**
  - model at most 2–3 processes;
  - prefer deterministic, hook-synchronized tests that pause one process at the critical point;
  - use repeat loops (about 20 runs under modest CPU load) only for failures that have actually been intermittent.

  A failure inside a loop is a defect to report with its log, not something to retry until it passes.
- **Before submitting,** run `./tools/verify --lane lint` and the tests for what you changed. The lint lane runs `cargo fmt --all -- --check` and `cargo clippy --locked --all-targets -- -D warnings`, with and without `test-support`, on the toolchain pinned in `rust-toolchain.toml`, which CI also uses. Don't override it with `RUSTUP_TOOLCHAIN` or `+toolchain`.
- **CI is the full verify.** CI runs every `./tools/verify` lane as its own job on Ubuntu against the pull request merged with main. macOS jobs run only for `qualify/**` pushes, because the macOS runner is this one Mac. A merge's macOS evidence is the local full verify of the exact qualifier tree; a qualifier macOS job that has already started must still pass, and its queued or runnerless ones are cancelled rather than waited for. Review starts as soon as a pull request is pushed and runs alongside CI, so needed changes are found before CI time is spent on a head that will be replaced. A pull request needs all of its CI jobs green (pull requests have no macOS jobs) before it is cleared and merged. Push once the lint lane and the tests for what you changed pass, and leave the full verify to CI. Run the full `./tools/verify` locally only when CI can't run, or when a reviewer asks.

## Where decisions live

Owner rulings and contracts live in:
- [`docs/semantic-evidence/decisions/`](docs/semantic-evidence/decisions/);
- [`docs/semantic-evidence/contract-v1.md`](docs/semantic-evidence/contract-v1.md);
- [`docs/local-topology.md`](docs/local-topology.md);
- [`docs/amendments/`](docs/amendments/README.md), for amendments made from #1388 on.

Issue bodies point at these rather than restating them. When they conflict, the ratified record wins.

**A new amendment** to a contract or decision goes in its own file, `docs/amendments/<contract>/<issue>-<slug>.md`, with the status header described in [`docs/amendments/README.md`](docs/amendments/README.md). The contract gets a one-line pointer at the rule it changes, never at the end of the file. That way two PRs amending the same contract don't conflict. Amendments made before #1388 stay where they are. The `checks` lane runs `tools/amendments.py`, which checks the headers, the pointers and the links.
