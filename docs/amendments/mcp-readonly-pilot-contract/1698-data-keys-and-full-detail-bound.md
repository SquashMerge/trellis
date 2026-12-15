# Amendment (#1698, #1699): `data`'s top-level keys in the advertised envelope, and a full-detail Explore frame under the host cap

- **Issue:** [#1698](https://github.com/SquashMerge/trellis/issues/1698), [#1699](https://github.com/SquashMerge/trellis/issues/1699)
- **Owner ruling:** name the top-level keys of `data` in each tool's advertised default output type, with field names and coarse types and no nested schemas, partly amending #1673 option B; full output schemas under `--full-output-schemas` and #1673's short descriptions are unchanged; re-pin the discovery-size test (#1698, owner, 2026-12-14). Explore's description says that compact answers the question and that `detail:"full"` is for provenance or proofs, and a full-detail page fits under the host's 51,200-byte output cap (#1699, 2026-12-14). The supervisor approved the measured pins (20,480 and 1,344 bytes) on 2026-12-14, after the measured cost exceeded the trace's estimate of about 2 KB.
- **Date:** 2026-12-14
- **Ratification:** proposed, for ratification under the supervisor's delegation
- **Amends:** [Amendment (#1673): short descriptions, visible selectors and a flat `data` envelope](1673-short-descriptions.md#amendment-1673-short-descriptions-visible-selectors-and-a-flat-data-envelope), [Amendment (#1590): small advertised output schemas](1590-small-output-schemas.md#amendment-1590-small-advertised-output-schemas), [#1640 failures, partial results, paging and bounds](1640-explore-compact-sections.md#failures-partial-results-paging-and-bounds)

`toolVersion` is **67** (previously 66), because the advertised catalog changes. That is
the one change to what a successful call returns, apart from where a full-detail Explore
page is cut (below). No tool accepts anything different, and the full output schemas
(`--full-output-schemas`) are unchanged apart from that constant.

- **Why.** With `data` typed as a bare object (#1673), an agent in OpenCode code mode no
  longer saw which fields an answer has, so it returned whole envelopes instead of the
  fields it needed. In the 2026-12-14 benchmark, raw-envelope results rose from 37 to 65
  calls, about +34k context tokens per trial, which roughly cancelled #1673's discovery
  saving. And #1673's Explore description ("`detail:"full"` adds proofs") led agents to ask
  for full detail first (7 of 9 callers trials). Full pages could reach the 65,536-byte
  frame cap, so 12 of OpenCode's 15 truncations at its 51,200-byte cap were full-detail calls.
- **`data`'s keys.** By default the advertised envelope types `data` as before, and adds
  `properties`: every top-level key an object `data` may carry under the full schema, read
  through every success branch, local `$ref`, `oneOf` and `anyOf`. Each key's type is
  coarse: the union of `null`, `boolean`, `object`, `array`, `number` and `string` that the
  full schema allows there, with an array's item types as `items:{type}`. Nothing deeper is
  described: no nested properties, descriptions or `required`. A key whose type can't be
  read accepts any value. This supersedes #1673's "no longer describes `data`'s keys" and
  restores #1590's rule for them, with coarse types.
- **Coarse numbers.** An integer is advertised as `number`, for `data`'s keys and for the
  other named top-level fields (`schemaVersion`, `requestId`). A code-mode renderer writes
  an `@integer` comment line for every integer, and the full schemas still say integer.
  The envelope stays a superset: it still accepts every instance the full schema accepts,
  and every real answer is validated against both. The tests also check that the envelope
  names every top-level key of every real answer's `data`.
- **Explore's description.** It now says that compact (the default) answers the question,
  with keys, locations, binding and freshness, and that `detail:"full"` is only for
  provenance or proofs. To stay within #1673's 256-byte budget, it no longer says that an
  ambiguous target returns candidates, because the advertised type now names
  `data.candidates`.
- **The full-detail frame.** A `detail:"full"` Explore answer is fitted under a
  49,152-byte frame, counted as #1584 counts the 65,536-byte wire bound: the whole JSON-RPC
  frame, with `structuredContent` and the text summary. It is therefore under the
  51,200-byte output cap of a code-mode host at any `limit`, the default included.
  Rows past the frame are cut exactly as at the wire bound (#1584, #1640). The section
  keeps its fitted prefix, its `page.nextOffset` is where the next page starts, and
  `data.omitted` holds the existing `{aspect, reason:"over_budget", offset, count}` entry.
  That entry's `offset` equals the section's `nextOffset`, and its `count` is the total minus
  that offset. The answer is `partial` and `truncated`, with `truncationReason:"response_bytes"`.
  Continue with that offset, `detail:"full"` and the one aspect. A required row that can't fit
  alone in that frame keeps the typed `range_too_large` refusal. Default page sizes are unchanged
  (callers and callees 6). Compact answers keep the 65,536-byte frame.
- **Measurements.** Discovery as OpenCode code mode renders it (`search({namespace:"trellis"})`,
  UTF-8 bytes, by the port in `tests/codemode-signature.mjs`): the
  default catalog goes from 18,474 to 23,428 bytes (+4,954, for 207 keys across 15 tools),
  and `--tools explore` from 1,256 to 1,369. Per tool: describe +270 (11 keys), find +169
  (6), search +209 (8), declaration +321 (13), outgoing +390 (14), incoming +479 (17), call
  graph +315 (12), references +523 (19), rules check +499 (19), rules explain +482 (18),
  show +84 (4), endpoints +173 (7), rules diff +450 (18), rules for +203 (8), metrics +387
  (15). Typing integers as numbers and arrays of objects as `Array<{}>` (shorter than
  `Array<unknown>`) saves 643 bytes over plain coarse types. The test pins both
  sizes, at 23,552 and 1,408 bytes. On the 60-caller fixture, a full-detail callers page
  is 6 rows and 29,746 bytes of section at the default limit; at `limit:50` it is cut at
  10 rows, and the answer is 46,793 bytes. Under the 65,536-byte frame alone it was cut at
  14 rows and 62,749 bytes, over the host's cap.
- **Not changed.** The full output schemas, server-side validation, the input envelope
  (#1682), the other descriptions, the per-entry and frame budgets of `tools/list`, and
  compact Explore paging.
