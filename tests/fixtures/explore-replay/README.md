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
is fixed across runs). Keep `workspace` and `seed` fixed across builds; choose a
fresh `state` path for each build. Put the seed, state and outputs outside the replay checkout.
For this revision specify two `runs` with different `output` files:
one with `detail` omitted and one with `"detail":"full"`. The runner changes
only that request field, uses the same modern MCP socket protocol and sequential
request IDs, and counts the exact response bytes (whole JSON-RPC frame with LF).
It reports the admitted pin, number of calls and typed failures, and mean and
maximum frame sizes. Compare the baseline and full-detail JSONL with `cmp`.

## #1640 measurement

Replayed all **694** calls in the checked-in extraction of
`trellis-evidence/1377/trace-analysis/calls-1210.json`. No fixture entries were
skipped during replay; the upstream extraction omits response-dependent arguments, removes
duplicates within each code execution, and drops the original workspace field.
All three runs include 134 typed failures: 5 `invalid_request`, 115 `not_found`
and 14 `unsupported_target`.

The replay checkout was `5a66adb3` (#1646, the post-#1639 baseline). Both builds
opened identical copies of one native index seed and served generation
`e86bcecb-fea2-4bf3-a1fe-7e08be6583de`, revision `1`. Sizes are UTF-8 bytes of
each modern MCP JSON-RPC reply, including its text summary and newline.

| Build and request | Total bytes | Mean bytes | Max bytes |
|---|---:|---:|---:|
| Post-#1639 baseline, omitted `detail` | 9,723,545 | 14,010.87 | 64,742 |
| #1640, omitted `detail` | 6,714,776 | 9,675.47 | 56,387 |
| #1640, `detail:"full"` | 9,723,545 | 14,010.87 | 64,742 |

The compact default reduced mean frame size by **30.94%**. `cmp` found all 694
full-detail frames byte-identical to the baseline.
