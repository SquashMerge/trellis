# Design note: several targets in one Explore call (#1704, part 2)

**Status: proposed, for review before building.** This is a contract change. §8 gives the
amendment text, for owner ratification. §9 recommends when to build it, and §11 lists the
owner decisions.

## Background

[#1704](https://github.com/SquashMerge/trellis/issues/1704): agents in OpenCode's code mode
fan out over a list of targets with `Promise.all`. In the 2026-12-14 benchmark, the calls
past the old 16-call limit were rejected. The owner ruled on 2026-12-14
([comment](https://github.com/SquashMerge/trellis/issues/1704#issuecomment-7712631876)) to do
both:

1. **Queue** calls past the limit. That is done:
   [#1704's queue amendment](../amendments/0009-checkout-worker/1704-expand-call-queue.md)
   is on main (#1713). A connection has **8 active** and **32 waiting** calls, and the daemon
   has **16 call workers**. A queued call waits **10 s** at most, and the **5 s** work
   deadline starts at the grant.
2. **Batch targets in Explore.** This note designs it. The ruling sets these rules:
   - a bounded `targets: [...]`, for example up to 16, with shared `aspect`, `detail` and
     `limit`;
   - one result per target, in order, each with its own status and completeness;
   - every target shares the response byte cap and the call deadline;
   - targets that don't fit are `truncated`, with a per-target continuation;
   - targets not reached before the deadline come back `deferred`;
   - one bad target doesn't fail the others;
   - a new amendment and a `toolVersion` bump.

Since the queue already stops the rejections, batching is about efficiency, not
correctness. A fan-out becomes one call, one admission, and one slot.

Explore is being reshaped by the Explore-first design
([1744](1744-explore-first-surface.md)), and #1775 is building its slices 1 and 2 now. This
note builds on that design's output rules (§2), budgets (§4) and amendment plan (§6).

## 1. The request

```
{schemaVersion:1, targets:string[], workspace?, kind?, aspects?, paths?, detail?,
 limit?, expectedBasis?}
```

Explore's other inputs from 1744 are added too: `metric?` and `depth?`.

- **`targets`** holds 1–16 distinct literals. Each one follows `target`'s existing rules: a
  nonempty literal, with no trimming, case folding or ranking.
- **Exactly one** of `target` and `targets` is present. With `target`, the call and its
  answer are unchanged.
- **Shared inputs** apply to every target: `workspace`, `kind`, `aspects`, `paths`,
  `detail`, `limit`, `expectedBasis`, `metric` and `depth`. Each keeps its single-call meaning.
- **Not with `targets`:** `offset` and `instance`. Each one fails `invalid_request` naming
  the field. Both address one target's page or one instance, so a batch never pages
  (§4).
- **Validation is all up front, and pure** (Decision 0009 §7, step 1). A malformed batch
  fails `invalid_request`, even at capacity: a wrong type, 0 or more than 16 targets, a
  duplicate, or `target` together with `targets`. Anything that needs the index, such as a
  lookup or a prospective-file check, is a per-target result (§3).
- **The request bound is unchanged:** the 16,384-byte request frame. No new per-field cap
  is added.

**Why strings, with one shared `kind`.** An array of `{target, kind?}` objects costs **155**
discovery bytes, against **29** for `Array<string>` (§7). The main producer of target lists
is `trellis_search` (1744 §3.1), whose hits are all `kind:"symbol"` today. So
`{targets: hits.map(h => h.target), kind: "symbol"}` round-trips exactly. A mixed list can
leave out `kind`, since resolution doesn't need it, or be split into calls. If agents turn
out to need a different kind per target, objects can be added later without breaking this
shape.

## 2. The answer

With `targets`, `data` is `{results: Result[]}`, one result per target, in request order:

| `status` | Carries | Meaning |
|---|---|---|
| `answered` | `data` | Exactly the single call's `data` for this target: `resolved`, `candidates`, `sections`, `omitted` and `page`. |
| `failed` | `error` | Exactly the single call's `error` object for this target, such as `not_found` with `candidates` (#1639, #1702). |
| `truncated` | `nextCall` | Resolved and read, but nothing fit in its share of the frame (§5). |
| `deferred` | `nextCall` | Not attempted before the batch stopped (§5). |

`Result = {target, status, data?, error?, nextCall?}`. `target` repeats the request literal.

- **One basis.** Every target is read at one admission and one configuration capture,
  exactly as #1584 requires of an attempt. `basis` and `catchingUp` appear once, on the
  envelope.
- **`nextCall`** is a single-target Explore call: this `target`, the shared inputs, and
  `expectedBasis` set to the batch's basis. So a continuation stays at the same snapshot or
  fails `revision_conflict`, which is the existing rule.
- **The envelope's `partial`** is true when any answered result is partial (#1584's OR
  rule), or when any result is `failed`, `truncated` or `deferred`. Its **`truncated`** is
  true when any answered result is truncated, or any result is `truncated` or `deferred`.
- **The text summary** stays within 512 bytes. For example: "16 targets: 13 answered,
  1 failed, 2 deferred; 212 rows."

## 3. Errors: per target or for the call

The rule: a failure that belongs to **one target's** resolution or reading is that target's
result. A failure of the **shared** call state fails the whole call, as it does today.

| Per target (`failed`) | Whole call |
|---|---|
| `not_found` and `unsupported_target` (#1639) | `invalid_request` for the request's shape (§1) |
| `invalid_request` for a prospective-file path (1744 §2.4) | `too_many_requests` (admission, #1713) |
| `bounded_work` | `index_not_ready` |
| `invalid_rules` and `rules_not_found` | `revision_conflict` (`expectedBasis` is checked once, before the first target) |
| `building` (a core this target needs is still unpublished at the answer reserve, §5) | `deadline_exceeded`, when no target is `answered` or `failed` |
| `not_found` for a rule instance (#1705) | cancellation; storage contention after its bounded retry; typed corruption; workspace and root failures |

Corruption, cancellation, the deadline and root failures already fail the whole single call
(#1584, "Admission, hints and fit"). They fail the whole batch too, because they make the
shared snapshot untrustworthy. A batch never answers with a partial failure.

## 4. Completeness and paging

- **Completeness stays with each section.** An answered result's sections carry exactly the
  labels and completeness that the single call would: #1674, #1688 and #1700. There is no
  batch-wide completeness. It would describe several unrelated relations, and 1744 §2.6
  forbids copying a header from a broader relation.
- **A batch never pages.** Every target is read at offset 0, so each section's
  `nextOffset` works as it does on a single call's first page. The continuation is a
  single-target call: the result's `target`, its resolved `kind`, one aspect, `offset`, and
  `expectedBasis` set to the batch basis. That is the call the 1744 tools block already
  teaches.
- **#1700's pinned last page** (`complete` on a last page above offset 0, at
  `expectedBasis`) arises only on those continuation calls. Its rule is unchanged.
- **Candidates** for an ambiguous literal page the same way, with a single-target
  continuation.
- **`truncated` and `deferred`** results carry `nextCall`. Repeating it reads that target
  alone, with the whole frame.

## 5. Bounds

**Targets:** at most **16**. That is the owner's example, and it gives each target a fair
share of at least about 4 KiB of the frame. A compact declaration answer or a six-row
callers page fits in that. More targets would leave most shares too small to fit anything.

**Response bytes:** one **65,536-byte** frame, with the summary in at most 512 bytes. This
is #1584's existing accounting, applied to the whole batch. Targets are fit in order. Target
*i* of *n* gets ⌊*remaining* ÷ (*n* − *i*)⌋ of the bytes left for results, and is fit into
that share by the existing single-call fitter (first rows in fixed order, then round-robin,
never skipping a blocked prefix). A share a target doesn't use passes to the targets after
it. A target whose mandatory first rows don't fit its share is `truncated`. This is
deterministic and keeps the fitter as it is: it only gets a smaller cap.

**Memory:** targets run one at a time. A target's materialized relations are released once
it is fit, and only its fitted JSON is kept. So the peak is one target's materialization
plus one frame, the same as today's single call plus 64 KiB.

**Work:** each target keeps its own per-section bounds (`bounded_work`, the dependency-row
cap, the reference-site bounds). The call's deadline bounds the batch.

**Deadline:** the 5 s work deadline from the grant (#1713) covers the whole batch.

- **The answer reserve.** No target starts after *deadline* − **500 ms**. A target still
  running at that point is abandoned, not cut short. It and every later target are
  `deferred`. The reserve leaves time to fit, serialize and make the send decision before
  the deadline. Decision 0009 §7's send-decision rechecks are unchanged.
- **Nothing decided.** If no target is `answered` or `failed`, the call fails
  `deadline_exceeded`, as a single call does, rather than answer with nothing in it.
- **Waiting for a core.** A batch waits for an unpublished architecture core at most once,
  for every target that needs it. A head that moves during that wait re-admits the whole
  attempt, as #1584 says, so every result keeps one basis. A target still waiting at the
  reserve is `building`.

## 6. Admission (#1605, #1713)

- **One batch is one call.** It holds one active slot on its connection and one of the
  daemon's 16 worker permits, however many targets it has. The queue's bounds, its FIFO
  order, the 10 s wait, cancellation and the `too_many_requests` texts are unchanged.
  Decision 0009 §7 needs no amendment.
- **What changes for a fan-out.** Sixteen single calls take all 8 active slots and 8 of the
  32 waiting places, and the waiting half starts only as slots free. One batch takes one
  slot, and makes one evidence admission instead of 16.
- **Fairness is unchanged.** A batch holds its worker for at most one deadline, the same as
  any slow single call. So the daemon-wide limit still bounds CPU and memory.
- **Cancelling a batch** cancels all of it, with no partial outcome, as for any call.
- **The trade-off.** Targets in a batch run one after another on one worker. For expensive
  targets, parallel single calls through the queue can finish sooner, and a batch may defer
  its tail. The tools block and the explore-checkout skill say so: batch cheap reads, such
  as declarations or the targets of one search; send separate calls for heavy sections.

## 7. Discovery cost

Measured on main `15f472f0` with `tests/codemode-signature.mjs`, on the Explore fixture
(1,302 bytes):

| Change | Code-mode bytes |
|---|---:|
| `target` becomes optional | +1 |
| `targets?: Array<string>` | +28 |
| … with the field note "At most 16." | +22 |
| `results?: Array<{}>` in the advertised `data` | +26 |
| **Total** | **+77** |
| *For comparison:* `targets` as `{target, kind?}` objects, plus `results` | +181 |

The tool description doesn't change. The tools block and the skills carry the guidance,
and they cost no discovery bytes.

**Against the 1744 budgets.** The prototype figures are from 1744 §4.

| Budget | Today | Prototype | Prototype + 77 | Proposed |
|---|---:|---:|---:|---:|
| `trellis_explore` entry | 1,664 | 1,642 | 1,719 | **1,728** |
| `explore` set | 1,728 | 1,680 | 1,757 | **1,792** |
| `default` set, from the flip | 3,584 | 3,520 | 3,597 | **3,648** |

So the 1744 budgets need **+64 bytes each**, about 2% of the default set. The other bounds
hold without change:

- the advertised JSON entry (4,096 bytes from the flip; today's entry is 1,832);
- the 16,384-byte `tools/list` frame;
- the full Explore entry (12,288 bytes). Its success schema is shallow (#1584), so `results`
  adds one loosely typed array, and the full input adds `targets` with its bounds. The slice
  measures both. If they don't fit, the amendment comes back for a budget decision instead
  of cutting a schema.

## 8. Proposed amendment

To be added as `docs/amendments/mcp-readonly-pilot-contract/1704-explore-batch-targets.md`,
with one-line pointers at #1584's "Session selection and input", "Closed output and rows"
and "Admission, hints and fit", and at the budget rule of 1744's amendment 7. **Proposed,
for owner ratification.** The `toolVersion` comes from the merge batch it lands in.

```markdown
# Amendment (#1704): several targets in one Explore call

- **Issue:** [#1704](https://github.com/SquashMerge/trellis/issues/1704)
- **Owner ruling:** [Batch targets in Explore: bounded `targets`, shared inputs, per-target status and completeness, shared byte cap and deadline, `truncated` and `deferred` targets](https://github.com/SquashMerge/trellis/issues/1704#issuecomment-7712631876)
- **Date:** 2026-12-14
- **Ratification:** proposed, for owner ratification
- **Amends:** [#1584 session selection and input](1584-explore.md#session-selection-and-input), [#1584 closed output and rows](1584-explore.md#closed-output-and-rows), [#1584 admission, hints and fit](1584-explore.md#admission-hints-and-fit), and the discovery budgets of #1744's tool-profiles amendment

## Input

Explore's input takes `targets`, 1–16 distinct literals, in place of `target`. Exactly one
of the two is present. Each literal follows `target`'s rules. Every other input applies to
each target with its single-call meaning. `offset` and `instance` are not accepted with
`targets`. Validation stays pure and comes first: a wrong type, a count outside 1–16, a
duplicate, `target` together with `targets`, or `offset` or `instance` with `targets` fails
`invalid_request`, naming the field. The 16,384-byte request bound is unchanged. A call with
`target` is unchanged.

## Output

With `targets`, `data` is `{results}`, one `{target, status, data?, error?, nextCall?}` per
target, in request order:

- `answered`: `data` is the single call's `data` for that target;
- `failed`: `error` is the single call's failure `error` for that target;
- `truncated`: the target resolved, but none of its rows fit its share;
- `deferred`: the target was not attempted before the call stopped.

`truncated` and `deferred` carry `nextCall`, the single-target Explore call for that target
with the shared inputs and `expectedBasis` set to the call's basis. Every target is read at
one admission and one configuration capture. The envelope's `basis` and `catchingUp` cover
them all. `partial` is the OR of the answered results' labels, and is also true when any
result is `failed`, `truncated` or `deferred`. `truncated` is the OR of the answered results'
truncation, and is also true when any result is `truncated` or `deferred`. Each section keeps
its own labels and completeness (#1674, #1688, #1700). There is no call-wide completeness. A
call with `targets` reads every section at offset 0. A section continues with a
single-target call.

## Failures

A lookup miss or unsupported target (#1639), a prospective-file `invalid_request`,
`bounded_work`, `invalid_rules`, `rules_not_found`, `building`, and a missing rule instance
are that target's `failed` result. The others are unaffected. These fail the whole call, as
they fail a single call:
- invalid input;
- capacity;
- `index_not_ready`;
- `revision_conflict`;
- cancellation;
- storage contention after its bounded retry;
- typed corruption;
- workspace and root failures.

## Bounds and fit

The call's answer is one 65,536-byte frame with a summary of at most 512 bytes. Targets are
fit in order. Target i of n gets floor(remaining / (n - i)) of the bytes left for results,
fit by the single-call fitter. A share a target doesn't use passes to later targets. Targets
are read one at a time, and each one's materialized relations are released once it is fit.
Each target keeps its per-section bounds.

The call's work deadline is unchanged and covers every target. No target starts within
500 ms of the deadline. A target still running then is abandoned and `deferred`, with every
target after it. If no target is `answered` or `failed`, the call fails `deadline_exceeded`.
The call waits for an unpublished architecture core at most once. A re-admission during
that wait restarts the whole attempt. A target that still lacks its core at the reserve is
`building`.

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
  batching included. Batching changes how agents fan out and how much context they use.
  The gate compares `default` with `full` on exactly those numbers.
- **After slice 7,** for three reasons:
  - #1775 and slices 3–6 are still changing Explore's input and envelope in the same files.
    The owner already sequenced batching after #1697 and #1705 for this reason.
  - Before the flip, Explore is in the `explore` and `preview` sets, so batching would also
    reopen slices 5 and 6's `preview` budgets (2,702 and 3,584). After it, one amendment
    changes the three numbers in §7.
  - Since the queue (#1713) already stops the rejections, nothing urgent waits on batching.
- **The alternative:** build it right after slice 4, for the `explore` arm only. The
  `explore` set then needs 1,792 bytes early, `preview`'s budgets each need +64, and every
  later slice rebases on the batch shape. Choose it only if the owner wants batching in the
  benchmark's `explore` arm sooner.

## 10. Tests

- **Validation:** 0 and 17 targets, a duplicate, `target` with `targets`, and `offset` or
  `instance` with `targets` each fail `invalid_request`, including at capacity.
- **Parity:** at one basis, each answered result's `data` equals the single call's `data`
  for that target at that basis. That holds for every kind and aspect, compact and full, with
  and without `paths`.
- **Per-target failures:** a miss with candidates, an unsupported target, `bounded_work` and
  `invalid_rules` among good targets. The others still answer, and the envelope is
  `partial`.
- **Call-level failures:** `revision_conflict`, typed corruption and cancellation fail the
  whole call, with no `results`.
- **Fit:** 16 targets that each fit alone but not together. The shares are deterministic,
  unused bytes pass forward, and a too-small share is `truncated` with a `nextCall` that
  answers it alone.
- **Deadline,** on the paused call clock:
  - a slow target at the reserve is `deferred`, along with every target after it;
  - a batch with nothing decided fails `deadline_exceeded`;
  - the send decision after the deadline is unchanged.
- **Core wait:** a head that moves during the wait re-admits the whole batch, so every
  result has one basis.
- **Admission:** a batch takes exactly one active slot and one worker permit. Eight batches
  and one more single call queue as #1713 says.
- **Discovery:** the §7 budgets, in the existing code-mode test, and the full entry within
  12,288 bytes.

## 11. Owner decisions

1. **The budgets:** +64 code-mode bytes for the Explore entry (1,728), the `explore` set
   (1,792) and the `default` set (3,648). These are the 1744 figures, which slice 7's
   amendment ratifies.
2. **Strings with one shared `kind`,** not per-target objects. Objects cost 155 bytes, not
   29.
3. **The 500 ms answer reserve,** and failing `deadline_exceeded` when nothing is decided.
4. **The timing:** after the flip and before the removal gate (§9).
