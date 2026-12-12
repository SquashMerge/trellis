# Amendment (#1659): retained effective stage for semantic deltas

- **Issue:** [#1659](https://github.com/SquashMerge/trellis/issues/1659)
- **Owner ruling:** [Approve the brief's successful-completion targets, capacity and rollback accounting, producer-batch compatibility, conservative dependency overflow and bounded dirty-candidate abandonment; t6 ratifies after independent review](https://github.com/SquashMerge/trellis/issues/1659#issuecomment-7641384932).
- **Date:** 2026-12-11
- **Ratification:** Ratified by the supervisor on 2026-12-12 under the owner's amendment-ratification delegation (2026-11-08). It records the owner's explicit 2026-12-11 ruling on #1659 (linked above). Text cleared by the factory's independent review at 75b1e9f3; Prime's PR source review still applies, and any later text change needs re-ratification.
- **Amends:** [T06 — Rebuild and cleanup](../../local-topology.md#t06--rebuild-and-cleanup)

## Scope and authority

Trellis may retain a disposable decoded FULL base and transactional
current-effective stage for ordinary semantic imports. This extends T06's
operation-private staging rule only for that retained optimization. The independent
private operation stage is still removed on every exit and is the only stage
attached for publication. Retained state is neither publication authority nor queue
state, and public readers never read it.

Only the ordinary checkout worker consumes or installs retained state. Frozen
producer preflight and S catch-up, including its FULL and witnessed continuations,
keep their independent validation, staging and lifecycle; they neither consume nor
install this cache. H, FIFO and watcher ordering are unchanged.

## Identity and reuse

The stable lookup key binds the cache format, running Trellis executable hash,
checkout index generation, qualified producer/root/target identity, selected FULL
batch ID and descriptor digest and canonical bytes/original captured pin, and
invariant admission/join inputs: settings, runtime, trust, source set, capture
components, decoder, discovery and payload-key join inputs. Hash the executable
once per activation; failure disables reuse. Name an entry by the tuple's SHA-256
and compare the stored tuple after lookup.

The effective delta descriptor and capture, latest global head and native revision,
and projection/payload identities are mutable witnesses, not stable key components.
At each pinned join attempt, the destination producer's actual selected batch must
match the retained current batch, and its selected FULL must match the admitted
FULL. A different batch selected for that producer is a typed miss even on the same
FULL. Native revision movement or another producer's publication alone does not
invalidate decoded input. The warm path still requires the existing shared
capture/destination-pin shape.

Ordinary admission remains mandatory, including source and coverage checks and
bounded authentication, decoding and proof validation of every incoming-own
artifact. Deltas remain cumulative relative to FULL. Diff complete effective
inventories by document key, including additions, deletions, renames, exclusions
and reversions; restore immutable base rows by keyed read on revert. Rediscover
documents with changed claims or exact native selected-version/extraction/context
witnesses, even when source bytes match.

Decoded input, discovery and result copies are separate reuse decisions. Preserve
projection-origin basis, pending, payload-key, scope/target/owner, destination
version, tally, availability, omitted/restored-sharing, inherited-dependency and
freshness guards. Retained result dependencies are usable only for the matching
payload/version/batch/join-input witness. A changed tuple ID with the same valid
payload does not alone force settlement; pending projection, changed
payload/version or a missing eligible copy candidate does. This does not authorize
arbitrary previous-delta result reuse.

Keep complete effective definitions, methods, scoped presence and information
counts, including removals and exact-target status changes. Settle the complete
affected set and preserve payload closure, reports and inherited freshness.
Compact recursive dependencies cover every string in claims and results, not just
primary symbols. Use fixed 64-bit SHA-256-derived fingerprints, document IDs and
claim/result contribution flags, indexed in both fingerprint/document orders.
Fingerprint collisions may add candidates, never authorize a copy; proof and
symbol identities remain exact. Bound distinct postings to 32,768 per document and
4,194,304 overall, accounting for both indexes at 256 bytes per posting within a
1 GiB budget. On overflow, remove that document's postings, mark its contribution
incomplete and treat it as affected whenever relevant global keys change; retain
language-wide unknown/capped/placeholder guards.

Keep incoming-own, effective and settlement row domains distinct. The sealed
private operation stage contains every admitted incoming-own row, including
unchanged repeated cumulative input and required zero-claim documents, plus the
inherited inputs required for affected settlement. Raw publication includes the
complete incoming-own document and proof inventory. Preserve exact canonical
proof, source and artifact identity across remapping; never attach the cache DBs.

## Publication, interruption and fallback

An ordinary resident FULL seeds both retained databases directly from its validated
decoded and discovered stage before CAS, so the first compatible delta can hit.
Install only after successful CAS; seeding remains best effort. Do not seed current
by a second pass through the base database. A cold delta may seed current from
validated effective work and base from authenticated, decoded original FULL
assignments. Missing original inputs make a seed unavailable, never partially
eligible. Do not promote the journal-disabled operation-stage SQLite file.

Before modifying eligible retained rows, durably mark the candidate dirty with its
operation nonce. Mutate transactionally while preparing the independent private
stage, then commit the candidate still dirty. Close retained connections and
release the operation-stage connection before index attachment. Publication remains
one atomic exact-attempt-head CAS, including capture retention and selected-FULL
rechecks, with no unvalidated or partial result.

After successful publication, attempt synchronous cache finalization to record the
actual selected batch and result witnesses, mark clean and advance successful-use
order, before completing the request and reporting producer success. Finalization
failure cannot fail, undo or replay a successful publication. Interruption before
dirtying may leave the prior entry eligible; afterward, dirty or uninstalled
candidates miss, including a crash after CAS but before finalization. A clean entry
still requires a match to actual per-producer selection.

On the first watcher/native join retry, lost CAS or typed cache-only failure after
retained work, abandon only that nonce's dirty candidate and disable retained use
and reseeding for the rest of the operation. Keep the admitted own-input checkpoint
(rows and IDs, descriptor, source/coverage and spool). Reset inherited
materialization, globals, copy/closure/output and prior-attempt witnesses, then
reconstruct ordinary inherited input once, without rehashing admitted sources or
redecoding own input. Subsequent attempts recompute native, projection and result
witnesses from their own pins.

Keep the existing maximum of eight join attempts, one cumulative lookup budget,
batch counters and operation-growth baseline/high-water ledger. No retry resets
those budgets or retained charges, and there is no ninth attempt. Cancellation or
drop closes and invalidates only its own state.

Missing, incompatible, corrupt, oversized, busy or unreadable cache state is a
typed optional-path miss and falls back to ordinary bounded decoding. Cache-only
I/O, corruption, compatibility and capacity failures are `CacheUnavailable` before
publication; do not catch arbitrary core errors. Admission refusals, cancellation,
main/operation storage errors and `storage_busy`, watcher and CAS outcomes retain
their existing types and behavior. Record a hit followed by `abandoned_<reason>`
when appropriate. Cold rebuilding and post-CAS finalization are best effort.
Retained state is rebuilt, never migrated or repaired.

## Capacity, ownership and cleanup

The exact top-level namespace is `<index-dir>/semantic-effective-v1/`, with a
separate advisory `cache.lock`, stable 64-lowercase-hex entry directories and
`building-<32 lowercase hex nonce>` scratch directories. Entries and scratch hold
`base.db`, `current.db` and their optional SQLite rollback journals.

| Limit | Ceiling |
|---|---:|
| Immutable base database | 3 GiB |
| Current-effective database | 6 GiB |
| Retained storage per stage | 24 GiB |
| Retained storage per checkout | 48 GiB |

The inclusive stage and checkout limits charge databases, indexes, freelists,
journals, lock/metadata, scratch, coexisting old and replacement entries, and
undeleted orphan residue. Enforce database page ceilings with `max_page_count`.
For a writable database with ceiling P, reserve P plus `2P + 1 MiB` rollback
space; the other database is not writable. Build databases serially, with indexes
before inserts, no cache savepoints/subjournals and no on-disk query temps. Dirty
and finalize transactions require the same reservation. Release reservations only
after transaction completion and observed file cleanup. Report actual and reserved
peak separately.

Keep the existing 1 GiB unit expansion, 8 million logical rows, 8 GiB operation
staging and 32 GiB operation-growth limits. The private stage stays charged to
operation staging; retained reservations and operation growth must be checked
jointly. Never credit eviction against a new operation's growth or reset accounting
on stage reset. Capacity exhaustion loses the optimization, not any core limit.

Use `journal_mode=DELETE`, `synchronous=FULL` and existing bounded SQLite write
behavior. Fsync new or renamed directory entries before eligibility and close and
reopen sealed base read-only. Never close a separate descriptor on a live SQLite
database. Acquire existing index-use protection before the exclusive cache lock;
that lock guards selection, mutation, finalization and eviction. Unavailable
ownership means optional miss or skipped cleanup, not evidence of inactivity.

Keep one eligible entry per producer's selected FULL. Before the first FIFO claim
on activation, and when reclaiming capacity, collect invalid/dead entries first,
then least recently successfully used entries, ordered by successful-use sequence
under lock with directory name as tie-break. Do not infer inactivity from age, PID,
timeout or failed lock acquisition. Cleanup never follows symlinks. Whole-index GC
recognizes only the exact new top-level namespace and retains existing eligibility,
verified exclusive-use and closed-inventory checks; unrelated entries remain
`unknown`.

Crash, power loss, disk exhaustion and detected SQLite, structural, accounting or
identity corruption may lose the optimization, never validation or atomic
publication. T00 applies: no same-user tamper defenses, full-cache integrity scans
or source reattestation are added.

## Successful-completion targets

For each compatible warm edit to `src/interfaces/rust_calls.rs`, then
`tools/metrics-oracle/src/main.rs`, the accepted bounds are **12.0 seconds
edit-to-observed-successful-done wall** and **6.0 seconds
importing-to-successful-done import**. Preserve cumulative root delta and nested-root
session emission. Wall starts immediately before the edit and includes
watcher/debounce; it ends at that run's first observed `done` with
`outcome=imported`. Import starts at its matching `importing` transition and ends
after attempted synchronous finalization and request completion, not at CAS.

Report CAS visibility separately, along with FULL warmup, compilation/startup and
lease time. Compare matching corpus, edit order, producer pin/settings and release
builds with the same observation method. Use one producer monotonic clock for
candidate import and the observer's monotonic clock for wall; do not subtract
cross-process monotonic timestamps. Retain poll resolution and conservative import
upper bounds, rounded upward. Missing matched importing/done evidence is
inconclusive. If timing or capacity misses under this workload, bring evidence back
for an owner ruling rather than changing the requirement.
