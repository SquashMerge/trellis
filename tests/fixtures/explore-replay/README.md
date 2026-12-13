# Explore replay set

`hard-20261210-explore-calls.json` holds the `trellis_explore` calls made by the trellis-explore arm of the 2026-12-10 hard benchmark run (#1377). It's used to measure Explore response sizes before and after a change, for example #1640, by replaying each call's `args` against an index of this repository.

- **Included:** only calls whose arguments were fixed in the agent's code. Calls whose arguments depended on an earlier response, such as a paging offset, are left out, and duplicates within one code execution are removed. The `workspace` field is removed; replay against your own workspace.
- **Fields:** `question` is the benchmark question ID, `trial` the repetition (t1–t3), `exec` the code execution within the trial, and `args` the exact call input.
- **Order:** calls are listed in the order they were made. Replay invalid calls as recorded; their error responses count too.

## Replay and compare

Use an unchanged checkout of this repository as the `workspace` for all runs. At
the build checkout, create `target/explore-replay.json`:

```json
{
  "workspace": "/absolute/path/to/replay-checkout",
  "seed": "/absolute/path/to/immutable-replay-seed",
  "state": "/absolute/path/to/new-baseline-state",
  "runs": [{"output": "/absolute/path/to/baseline.jsonl"}]
}
```

Run `cargo test --locked --features test-support --test mcp explore_replay_hard_trace -- --ignored --nocapture`.
To run on #1646, copy `tests/mcp/explore_replay.rs` to that build checkout and add its
module to `tests/mcp/main.rs`. The runner publishes a native index in `seed` on the
first run. It copies that inactive index and state into a new `state` directory
before each build's daemon starts. It holds startup reconciliation and warms the
architecture core so every call uses exactly the seed's pin (`catchingUp:true`
is fixed across runs). Keep `workspace` fixed across builds and reuse the seed
when the index schemas are compatible. Otherwise, build one seed per schema from
the same workspace. Choose a fresh `state` path for each build. Put the seed,
state and outputs outside the replay checkout.
For this revision specify two `runs` with different `output` files:
one with `detail` omitted and one with `"detail":"full"`. The runner changes
only that request field, uses the same modern MCP socket protocol and sequential
request IDs, and counts the exact response bytes (whole JSON-RPC frame with LF).
It reports the admitted pin, number of calls and typed failures, and mean and
maximum frame sizes. With a shared seed, compare baseline and full-detail JSONL
with `cmp`. For the size report, join frames to fixture calls by sequential
JSON-RPC ID and group the raw byte lengths by the request’s `kind`, including a
separate bucket for omitted `kind`.

## #1640 measurement

Replayed all **694** calls in the checked-in extraction of
`trellis-evidence/1377/trace-analysis/calls-1210.json`. No fixture entries were
skipped during replay; the upstream extraction omits response-dependent arguments, removes
duplicates within each code execution, and drops the original workspace field.
All three runs include 134 typed failures: 5 `invalid_request`, 115 `not_found`
and 14 `unsupported_target`.

The replay workspace was the tracked source tree of `5a66adb3` (#1646, the
post-#1639 baseline) for every run. The repaired build was `29bbf6f0`, which
includes main at `bf742efd`. Main raised the database schema from 53 to 54,
so the two builds published separate native seeds from that same source tree.
Each seed served revision `1`: baseline generation
`10dd00f3-cc31-480f-8609-c2984633d9f2`; repaired generation
`287a89e6-be45-4f3f-8fa3-a16ea61b59b8` (shared by compact and full runs).
Sizes are UTF-8 bytes of the complete modern MCP JSON-RPC reply, including its
text summary and newline. The kind buckets use the recorded request, not the
resolved target or reply status.

| Request kind | Baseline calls | Baseline mean (B) | Baseline median (B) | Compact calls | Compact mean (B) | Compact median (B) |
|---|---:|---:|---:|---:|---:|---:|
| **Overall** | 694 | 14,054.09 | 10,931.00 | 694 | 9,723.12 | 7,791.50 |
| Omitted | 6 | 743.67 | 678.00 | 6 | 743.67 | 678.00 |
| `app` | 2 | 24,198.00 | 24,198.00 | 2 | 25,431.00 | 25,431.00 |
| `directory` | 5 | 29,114.60 | 24,051.00 | 5 | 29,869.40 | 24,927.00 |
| `endpoint` | 25 | 2,283.68 | 2,625.00 | 25 | 2,301.28 | 2,645.00 |
| `file` | 261 | 17,645.41 | 20,493.00 | 261 | 13,253.61 | 13,897.00 |
| `layer` | 8 | 9,818.50 | 875.00 | 8 | 9,284.12 | 875.00 |
| `symbol` | 387 | 12,439.32 | 6,437.00 | 387 | 7,628.37 | 3,764.00 |

Compact reduced the overall mean frame size by **30.82%** and the median by
**28.72%**. Total bytes fell from 9,753,537 to 6,747,848; the largest frame fell
from 64,790 to 56,435 bytes. Every repaired `detail:"full"` frame had the same
byte length as its baseline counterpart, so its size statistics match in every
bucket. This is size parity, not byte-for-byte identity across the two seeds.
