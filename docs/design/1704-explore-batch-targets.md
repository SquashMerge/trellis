# Design note: several targets in one Explore call (#1704, part 2)

**Status: revised after Prime's design hold. Under review again before building.** This is a
contract change. §8 gives the amendment text, for owner ratification once the shape is
cleared. §9 recommends when to build it, and §11 lists the owner decisions.

Prime's [review](https://github.com/SquashMerge/trellis/pull/1785#issuecomment-7871440503)
of the first draft accepted the base shape: literal strings, shared inputs, ordered results
at one admitted snapshot, one slot, separate target and call failures, and single-target
pages. It asked for five fixes, made in this revision:

- **A bounded skeleton.** The first draft's `nextCall` repeated the shared inputs on every
  entry, so 15 deferred entries could need 133,889 bytes. Continuations are now rebuilt
  from the caller's own request (§2.3), and the request keeps room for them (§1).
- **#1698's 49,152-byte full-detail cap** is kept (§5.1).
- **Fit and progress are separate.** Each target's share bounds what the batch returns. The
  single-call cap still decides whether a row can advance at all (§5.2). Each result
  carries its own labels (§2.2).
- **A cooperative cutoff,** with byte-only and time-only outcomes kept apart (§5.3).
- **Per-aspect pinning.** `expectedBasis` pins evidence, not configuration (§4.2).

## Background

[#1704](https://github.com/SquashMerge/trellis/issues/1704): agents in OpenCode's code mode
fan out over a list of targets with `Promise.all`. The owner ruled on 2026-12-14
([comment](https://github.com/SquashMerge/trellis/issues/1704#issuecomment-7712631876)) to do
both of these:

1. **Queue calls past the limit.** That is done:
   [#1704's queue amendment](../amendments/0009-checkout-worker/1704-expand-call-queue.md)
   is on main (#1713). Each connection has **8 active** and **32 waiting** calls, and the
   daemon has **16 call workers**. A queued call waits at most **10 s**. The **5 s** work
   deadline starts when a call is granted.
2. **Batch targets in Explore,** which this note designs. The ruling sets these terms:
   - a bounded `targets: [...]`, for example up to 16, with shared `aspect`, `detail` and
     `limit`;
   - one result per target, in order, each with its own status and completeness;
   - one response byte cap and one call deadline for the whole batch;
   - targets that don't fit are `truncated`, with a per-target continuation;
   - targets not reached before the deadline are `deferred`;
   - one bad target doesn't fail the others;
   - a new amendment, and a `toolVersion` bump.

The queue already stops the rejections, so batching is about efficiency, not correctness.
A fan-out becomes one call, with one admission and one slot. This builds on the Explore-first
design ([1744](1744-explore-first-surface.md)): its output rules (§2), budgets (§4) and
amendment plan (§6).

## 1. The request

```
{schemaVersion:1, targets:string[], workspace?, kind?, aspects?, paths?, detail?,
 limit?, expectedBasis?}
```

The inputs 1744 adds (`metric?` and `depth?`) are accepted too.

- **`targets`** is 1–16 distinct literals. Each follows `target`'s existing rules: nonempty,
  never trimmed, case-folded or ranked.
- **Exactly one** of `target` and `targets` is present. With `target`, the call and its
  answer are unchanged.
- **Shared inputs** apply to every target, each with its single-call meaning: `workspace`,
  `kind`, `aspects`, `paths`, `detail`, `limit`, `expectedBasis`, `metric` and `depth`.
- **Not allowed with `targets`:** `offset` and `instance`, which address one target's page
  or one instance. A batch never pages (§4).
- **Room for continuations.** A call with `targets` must arrive in a frame of at most
  **16,128 bytes**: the 16,384-byte request bound less a 256-byte reserve. Its continuations
  (§2.3) can then never exceed the request bound. A larger batch frame fails
  `invalid_request`, naming `targets`. A single-target call keeps the whole 16,384 bytes.
- **Validation is pure and comes first** (Decision 0009 §7, step 1), so it fails
  `invalid_request` even at capacity. It rejects:
  - a wrong type;
  - 0 or more than 16 targets;
  - a duplicate target;
  - `target` together with `targets`;
  - `offset` or `instance` with `targets`;
  - a frame over 16,128 bytes.

  Anything that needs the index, such as a lookup or a prospective-file check, is a
  per-target result instead (§3).

**Why strings with one shared `kind`.** Objects of the form `{target, kind?}` cost 155
discovery bytes, against 29 for `Array<string>` (§7). The main source of target lists is
`trellis_search` (1744 §3.1). Its hits are all `kind:"symbol"` today, so
`{targets: hits.map(h => h.target), kind: "symbol"}` round-trips exactly. A mixed list can
leave `kind` out, which resolution doesn't need, or be split into several calls.

## 2. The answer

### 2.1 Results

With `targets`, `data` is `{results: Result[]}`, one result per target, in request order:

```
Result = {target, status, partial?, truncated?, truncationReason?, data?, error?}
```

| `status` | Carries | Cause |
|---|---|---|
| `answered` | `data`, and the result's labels (§2.2) | The target was read and a prefix of its answer fit its share. |
| `failed` | `error` | One target's own resolution or read failed (§3). |
| `truncated` | nothing else | **Bytes only.** The target was read in full, but neither its minimal answer nor its failure fit its share (§5.2). |
| `deferred` | nothing else | **Time only.** The cooperative cutoff came before this target was decided (§5.3). |

`target` repeats the request literal. Its minimal JSON escaping is never longer than the
escaping the caller sent.

### 2.2 Labels: which belong to a result, and which combine

An answered result carries the labels the single call's envelope would carry **for the
prefix the batch returned**: `partial`, `truncated` and `truncationReason`. This prefix can
be shorter than a standalone call's. A result can also have labels and no sections, as
when an ambiguous literal returns a candidates page.

- **`data`** is built by the single-call projection from that retained prefix. When the
  standalone call's prefix also fits the share, `data` and the labels equal the standalone
  call's exactly.
- **The envelope's `basis` and `catchingUp`** cover every result. All targets are read at
  one admission (§4.1).
- **The envelope's `partial`** is true when any result's `partial` is true, or when any
  result is `failed`, `truncated` or `deferred`.
- **The envelope's `truncated`** is true when any result's `truncated` is true, or any
  result is `truncated` or `deferred`.
- **The envelope's `truncationReason`** takes the first reason that applies, in this order:
  1. `response_bytes`, when any result is cut by bytes or is `truncated`;
  2. `limit`;
  3. `callee_text`;
  4. `deadline`, a new value used only by batches, when any result is `deferred`.
- **No batch-wide completeness.** Each section keeps its own (#1674, #1688, #1700). A summary
  across several relations would copy a broader header, which 1744 §2.6 forbids.
- **The text summary** stays within 512 bytes. For example: "16 targets: 13 answered,
  1 failed, 2 deferred; 212 rows."

### 2.3 Continuations, rebuilt by the caller

No result repeats the shared inputs. A continuation is the caller's own request,
rewritten:

- **Retry:** for `truncated` and `deferred` results, resend the same call with `targets` set
  to those literals, in order, and `expectedBasis` set to the answer's `basis`.
- **One target alone:** `target` set to the literal, the shared inputs, and `expectedBasis`
  set to the answer's `basis`. This form gets a target the whole frame.
- **A section page:** the single-target form, with that one aspect, `kind` set to the
  resolved kind, and `offset` set to the section's `nextOffset`. It is the call the 1744
  tools block already teaches.

**Every continuation fits the request bound.** The proof assumes a JSON-RPC wrapper and
request ID no longer than the original call's. Against the original frame of at most 16,128
bytes:

- **The retry** drops at least one decided target and adds `expectedBasis`, at most
  108 bytes. It grows by at most 108 bytes.
- **The single-target and page forms** drop every other target and add at most 176 bytes:
  - `expectedBasis`, 108 bytes;
  - `offset`, 26 bytes;
  - `aspects` with one aspect, 26 bytes;
  - `kind`, 19 bytes;
  - less the 3 bytes saved by writing `target` instead of `targets`.

The worst case is 16,128 + 176 = 16,304 bytes, under 16,384.

There is no unrepresentable continuation, so no fallback is needed for one. No input is
dropped, and the server never names a call it would refuse.

## 3. Errors: one target or the whole call

A failure that belongs to **one target's** resolution or read is that target's `failed`
result. A failure of **shared** call state fails the whole call, as it does today.

**One target (`failed`):**

- `not_found` and `unsupported_target` (#1639). The error carries its candidates, which
  count against the target's share (§5.2).
- `invalid_request` for a prospective-file path (1744 §2.4).
- `range_too_large`, when a row or the section descriptors exceed the single-call cap
  itself, exactly as a standalone call fails (§5.2).
- `bounded_work`, `invalid_rules` and `rules_not_found`.
- `building`, for a target whose answer needs an architecture core that isn't published
  yet. A batch never waits for a core (§5.3).
- `not_found` for a rule instance (#1705).

**The whole call:**

- `invalid_request`, for the request's shape (§1);
- `too_many_requests`, from admission (#1713);
- `index_not_ready`;
- `revision_conflict`. `expectedBasis` is checked once, before the first target;
- `deadline_exceeded`, when nothing was decided (§5.3);
- cancellation;
- storage contention after its bounded retry;
- typed corruption;
- workspace and root failures.

Corruption, cancellation, the hard deadline and root failures already fail a single call
(#1584, "Admission, hints and fit"). They fail a batch too, because they make the shared
snapshot untrustworthy. A batch never answers with a partial failure.

## 4. Snapshot, pins and paging

### 4.1 One admission

A batch makes one evidence admission and one configuration capture, and reads every target
from them (#1584's attempt). Retrying after storage contention re-admits and recomputes
**every** target, so all results keep one basis and one capture. A batch has no other
re-admission, because it never waits for a core (§5.3).

### 4.2 What pins a continuation, aspect by aspect

`expectedBasis` pins the admitted **evidence revision**. It does not pin the configuration,
the rules file. A continuation is a new call, so it makes a new configuration capture. The
existing per-aspect semantics apply, unchanged:

| Aspects | Pinned by `expectedBasis` | Configuration |
|---|---|---|
| `declaration`, `callers`, `callees`, `references` and `source` on native kinds | yes; a moved head fails `revision_conflict` | not read |
| `rules`, `endpoints`, and the app or layer membership behind any aspect | the evidence part only | captured again. A changed rules file is reported by the section's configuration descriptor, not by `revision_conflict`. This is 1744 §2.2's caveat for app and layer metrics. |
| `metrics` above offset 0 | needs `expectedBasis` (#989) | on app and layer targets, as the row above |
| an endpoint instance | not reachable from a batch: `instance` is single-target only, and it already checks its configuration `contentHash` (1744 §2.4) | – |

This note proposes no new configuration fence.

### 4.3 Paging

Every target is read at offset 0. A section's `nextOffset`, and an ambiguous literal's
candidates page, continue with a single-target call (§2.3). #1700's pinned last page
(`complete` at an offset above 0, at `expectedBasis`) arises only on those calls, and its
rule is unchanged.

## 5. Bounds

### 5.1 The frame, and the skeleton reserved first

The whole batch answer fits one frame, counted as #1584 counts it:

- **65,536 bytes** for `detail:"compact"`;
- **49,152 bytes** for `detail:"full"`, per #1698.

The text summary takes at most 512 bytes within that frame.

**The skeleton is reserved before any target is read:** the envelope, the summary, and one
`{"target":…,"status":"deferred"}` entry for every target. Each entry costs at most
34 bytes plus the target's bytes, and the targets' bytes fit within the 16,128-byte request.
So the skeleton is at most **16,672 bytes**, plus about 1 KiB of envelope and the 512-byte
summary, about 18 KiB in all. That is well under 49,152, so a batch can always answer.

### 5.2 Each target's share, and standalone progress

The bytes left after the skeleton are shared in order. Target *i* of *n* may grow its entry
from the skeleton by up to ⌊*left* ÷ (*n* − *i*)⌋ bytes. Whatever it doesn't use passes to
the targets after it.

Two caps are kept apart:

- **The share** bounds the composite the batch returns: the result's `data` and labels, or
  its `error`.
- **The single-call cap** (65,536 or 49,152 bytes) still decides, as today, whether a row,
  the section descriptors or a candidate can advance at all. `Frame::sections` and
  `Frame::candidates` use one cap for both checks today. They get two arguments.

This gives each outcome:

| Case | Outcome |
|---|---|
| The rows fit the share | `answered`, with the same prefix as a standalone call |
| A row fits alone under the single cap, but not within the share | `answered`, with the section cut by bytes: `truncated`, an `over_budget` omission, and a `nextOffset` that a single-target page can advance |
| The section descriptors fit the single cap, but not the share | `truncated`, with no data |
| A row or the descriptors exceed the single cap itself | `failed` with `range_too_large`, as the standalone call fails |
| A failure's `error`, with its candidates, doesn't fit the share | `truncated`. A retry alone returns the full error. |

### 5.3 Time: the cooperative cutoff

The Explore reader and fitter are synchronous on the admitted read, and they call a `check`
closure throughout. A batch runs its targets one at a time, on the call's one worker. It
never detaches a target read, and never uses a second worker.

- **Two checks.** A batch's `check` tests the same hard conditions as today, cancellation
  and the call's hard deadline. Either one fails the whole call. It also tests a
  **per-target cutoff** at *deadline* − **500 ms**.
- **What the cutoff does.** It ends the in-flight target at its next `check`. All of that
  target's work is discarded, including its materialized relations and any partial fit.
  The target, and every target after it, is `deferred`. Targets already decided keep their
  fitted entries.
- **What the core finishes after the cutoff.** Only work on decided entries: the envelope,
  the summary and the send decision. The 500 ms reserve covers the longest interval between
  `check` calls plus serialization. If the decision still misses the hard deadline,
  Decision 0009 §7's send-decision recheck makes it `deadline_exceeded`, unchanged.
- **Core waits.** A batch never waits for an unpublished architecture core. A target that
  needs one is `failed` with `building` at once, never `deferred`. Retried alone, it waits
  as a single call does. So a batch has no core-wait re-admission, and keeps one basis.
- **Byte-only and time-only outcomes stay apart:**
  - `truncated` comes only from bytes, after a target's work completed;
  - `deferred` comes only from the cutoff;
  - a batch whose every target was read, but which came back `truncated` by bytes, is a
    successful answer;
  - **`deadline_exceeded`** is returned only when the cutoff fires before **any** target is
    decided, where decided means `answered`, `failed` or `truncated`. A single slow first
    target fails exactly as a single call would.

### 5.4 Memory and work

Targets run one at a time. A target's materialized relations are released once it is fit,
or discarded at the cutoff. Only its fitted entry is kept. So the peak is one target's
materialization plus one frame. Each target keeps its own per-section work bounds:
`bounded_work`, the dependency-row cap and the reference-site bounds. The call's deadline
bounds the batch.

## 6. Admission (#1605, #1713)

- **One batch is one call.** It holds one active slot and one worker permit, whatever its
  target count. The queue's bounds, FIFO order, the 10 s wait, cancellation and the
  `too_many_requests` texts are all unchanged. Decision 0009 §7 needs no amendment.
- **A fan-out.** Sixteen single calls fill all 8 active slots and 8 of the 32 waiting places.
  One batch takes one slot, and makes one evidence admission instead of 16.
- **Fairness is unchanged.** A batch holds its worker for at most one deadline, like any slow
  single call.
- **Cancelling a batch** cancels all of it, with no partial outcome.
- **The trade-off.** A batch's targets run one after another on one worker. For heavy
  targets, parallel single calls through the queue can finish sooner. The tools block and the
  explore-checkout skill say so: batch cheap reads, such as declarations or the hits of one
  search; send separate calls for heavy sections.

## 7. Discovery cost

Measured on main `15f472f0` with `tests/codemode-signature.mjs`, against the Explore fixture
(1,302 bytes). The advertised result items are loose `{}` (#1698), so this revision's result
and continuation shape doesn't change the figure. The slice re-measures it.

| Change | Code-mode bytes |
|---|---:|
| `target` becomes optional | +1 |
| `targets?: Array<string>` | +28 |
| … with the field note "At most 16." | +22 |
| `results?: Array<{}>` in the advertised `data` | +26 |
| **Total** | **+77** |
| *For comparison:* `targets` as `{target, kind?}` objects, plus `results` | +181 |

The tool description is unchanged. The guidance goes in the tools block and the skills, which
cost no discovery bytes.

Against the 1744 budgets, using 1744 §4's prototype figures:

| Budget | Today | Prototype | Prototype + 77 | Proposed |
|---|---:|---:|---:|---:|
| `trellis_explore` entry | 1,664 | 1,642 | 1,719 | **1,728** |
| `explore` set | 1,728 | 1,680 | 1,757 | **1,792** |
| `default` set, from the flip | 3,584 | 3,520 | 3,597 | **3,648** |

These are owner decisions (§11), taken after the shape is cleared.

The other bounds hold without change:

- the advertised JSON entry (4,096 bytes from the flip);
- the 16,384-byte `tools/list` frame;
- the 12,288-byte full Explore entry. Its success schema is shallow (#1584), and the slice
  measures it. If it doesn't fit, the amendment comes back for a decision.

## 8. Proposed amendment

To be added as `docs/amendments/mcp-readonly-pilot-contract/1704-explore-batch-targets.md`,
with one-line pointers at three sections of #1584 ("Session selection and input", "Closed
output and rows" and "Admission, hints and fit") and at the budget rule of 1744's
amendment 7. **Proposed, for owner ratification.** The `toolVersion` comes from the merge
batch it lands in.

```markdown
# Amendment (#1704): several targets in one Explore call

- **Issue:** [#1704](https://github.com/SquashMerge/trellis/issues/1704)
- **Owner ruling:** [Batch targets in Explore: bounded `targets`, shared inputs, per-target status and completeness, shared byte cap and deadline, `truncated` and `deferred` targets](https://github.com/SquashMerge/trellis/issues/1704#issuecomment-7712631876)
- **Date:** 2026-12-14
- **Ratification:** proposed, for owner ratification
- **Amends:** [#1584 session selection and input](1584-explore.md#session-selection-and-input), [#1584 closed output and rows](1584-explore.md#closed-output-and-rows), [#1584 admission, hints and fit](1584-explore.md#admission-hints-and-fit), and the discovery budgets of #1744's tool-profiles amendment

## Input

Explore takes `targets`, 1–16 distinct literals, in place of `target`. Exactly one of the
two is present, and each literal follows `target`'s rules. Every other input applies to
each target with its single-call meaning. `offset` and `instance` are not accepted with
`targets`. A call with `targets` arrives in a frame of at most 16,128 bytes.

Validation stays pure and comes first. Each of these fails `invalid_request`, naming the
field:
- a wrong type;
- a count outside 1–16;
- a duplicate;
- `target` together with `targets`;
- `offset` or `instance` with `targets`;
- a larger frame.

A call with `target` is unchanged.

## Output

With `targets`, `data` is `{results}`, one entry per target, in request order. Each entry is
`{target, status, partial?, truncated?, truncationReason?, data?, error?}`. `status` is one
of:
- `answered`: `data` is the single-call projection of the prefix that fit the target's
  share, and the labels are the single envelope's labels for that prefix;
- `failed`: `error` is the target's single-call failure;
- `truncated`: the target's work completed, but neither its minimal answer nor its failure
  fit its share. This status comes from bytes only.
- `deferred`: the cutoff came before the target was decided. This status comes from time
  only.

Every target is read at one admission and one configuration capture. The envelope's `basis`
and `catchingUp` cover them all. `partial` and `truncated` are the OR of the entries'
labels, and are true when any entry is `failed`, `truncated` or `deferred`.
`truncationReason` is the first of `response_bytes`, `limit`, `callee_text` and `deadline`
that applies. `deadline` is new, and means an entry was `deferred`. Each section keeps its
own labels and completeness (#1674, #1688, #1700). There is no call-wide completeness.

Entries repeat no shared input. A continuation is the caller's request, rewritten with the
answer's `basis` as `expectedBasis`:
- the `truncated` and `deferred` literals as `targets`; or
- one literal as `target`; or
- for a section page, one literal, its resolved `kind`, that aspect and `nextOffset`.

`expectedBasis` pins the evidence revision. Configuration-dependent aspects make a new
capture, under their existing per-aspect rules. A batch reads every section at offset 0.

## Failures

These are the target's `failed` entry, and the other targets are unaffected:
- a lookup miss or unsupported target (#1639);
- a prospective-file `invalid_request`;
- `range_too_large` against the single-call cap;
- `bounded_work`, `invalid_rules` and `rules_not_found`;
- `building`, which a batch reports without waiting for the core;
- a missing rule instance.

These fail the whole call, as they fail a single call:
- invalid input;
- capacity;
- `index_not_ready`;
- `revision_conflict`;
- cancellation;
- the hard deadline;
- storage contention after its bounded retry;
- typed corruption;
- workspace and root failures.

When no entry is decided before the cutoff, the call fails `deadline_exceeded`.

## Bounds and fit

The answer is one frame: 65,536 bytes compact, or 49,152 for `detail:"full"` (#1698). Its
summary is at most 512 bytes. The envelope, the summary and a `deferred` entry for every
target are reserved first. Target i of n may then grow its entry by
floor(left / (n - i)) bytes, and a share it doesn't use passes on. The share bounds what is
returned. The single-call cap still decides whether a row, the descriptors or a candidate
can advance. Targets are read one at a time, and each target's materialized relations are
released once it is fit. Each target keeps its per-section bounds.

The call's hard deadline and cancellation are unchanged and fail the whole call. A
cooperative cutoff 500 ms before the deadline ends the in-flight target at its next check.
Its work is discarded, and it and every later target are `deferred`. A storage-contention
retry re-admits and recomputes every target.

## Admission

A call with `targets` is one call for admission: one active slot and one worker permit
(#1704's queue amendment). Decision 0009 §7 is unchanged.

## Discovery

The advertised input adds `targets`, with the note "At most 16.". The advertised `data` adds
`results`. Explore's description is unchanged. The code-mode budgets of the Explore-first
profiles rise by 64 bytes:
- the Explore entry, from 1,664 to 1,728;
- the `explore` set, from 1,728 to 1,792;
- the `default` set, from 3,584 to 3,648.

The full Explore entry stays within 12,288 bytes. `toolVersion` is **N** (previously M),
under the once-per-merge-batch rule.
```

## 9. When to build it

**Recommendation: after the flip (slice 7), before the removal gate (slice 8).**

- **Before slice 8,** so that the gate's hard2 run measures the Explore surface that ships,
  batching included. Batching changes how agents fan out and how much context they use, and
  the gate compares `default` with `full` on exactly those numbers.
- **After slice 7,** because:
  - #1775 and slices 3–6 are still changing Explore's input and envelope in the same files.
    The owner already put batching after #1697 and #1705 for the same reason.
  - Before the flip, batching would also reopen `preview`'s budgets for slices 5 and 6.
  - The queue (#1713) already stopped the rejections, so nothing urgent is waiting.
- **The alternative** is to build it right after slice 4, for the `explore` arm only. Choose
  that only if the owner wants batching in the benchmark's `explore` arm sooner.

## 10. Tests

- **Validation:**
  - 0 and 17 targets;
  - a duplicate;
  - `target` with `targets`;
  - `offset` or `instance` with `targets`;
  - a 16,129-byte batch frame.

  Each fails `invalid_request`, including at capacity.
- **Continuations:** from a 16,128-byte batch, the retry, single-target and section-page
  forms are built and accepted, each under 16,384 bytes. This includes a batch with
  161 globs.
- **The skeleton:** 16 long targets and 161 globs, with the first target answered and 15
  deferred, fit within 49,152 bytes for `detail:"full"` and 65,536 for compact.
- **Labels and parity,** for every kind and aspect, compact and full, with and without
  `paths`:
  - an answered result with the same retained prefix has the same facts and labels as the
    single call;
  - when the standalone prefix fits the share, its `data` and labels equal the single call's
    exactly.
- **An ambiguous target:** a candidates page with labels and no sections.
- **Share and progress:**
  - a row that fits alone but not within its share is byte-cut, and its `nextOffset`
    advances as a single-target page;
  - a row too large for the single cap is `range_too_large`;
  - descriptors larger than the share are `truncated`;
  - a `not_found` whose candidates don't fit is `truncated`;
  - unused shares pass forward.
- **Per-target and call failures:**
  - a miss, `bounded_work`, `invalid_rules` and `building` among good targets leave the
    others answered;
  - `revision_conflict`, typed corruption, cancellation and the hard deadline fail the whole
    call.
- **Time,** on the paused call clock:
  - byte-only exhaustion: every target read, some `truncated`, and a successful answer;
  - a cutoff after some targets are decided: the in-flight target and the rest are
    `deferred`, with nothing of the in-flight target returned;
  - a cutoff before any target is decided: `deadline_exceeded`;
  - the send decision after the hard deadline is unchanged.
- **One basis:**
  - a storage-contention retry recomputes every target at the new admission;
  - a target needing an unpublished core is `building` at once, with no re-admission.
- **Pins:** a rules edit between a batch and its continuation shows in the section's
  configuration descriptor, not as `revision_conflict`. A moved head fails the pinned
  continuation with `revision_conflict`.
- **Admission:** a batch takes exactly one active slot and one worker permit.
- **Discovery:** the §7 budgets in the code-mode test, and the full entry within 12,288 bytes.

## 11. Owner decisions

These go to the owner once the shape is cleared:

1. **The budgets:** +64 code-mode bytes each for the Explore entry (1,728), the `explore`
   set (1,792) and the `default` set (3,648).
2. **Strings with one shared `kind`**, rather than objects, which cost 155 bytes, not 29.
3. **The reserves:** the 500 ms cutoff, and the 256-byte request reserve (16,128-byte batch
   frames).
4. **Timing:** after the flip and before the removal gate (§9).
