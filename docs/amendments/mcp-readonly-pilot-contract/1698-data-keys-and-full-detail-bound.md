# Amendment (#1698, #1699): `data`'s top-level keys in the advertised envelope, and a full-detail Explore frame under the host cap

- **Issue:** [#1698](https://github.com/SquashMerge/trellis/issues/1698), [#1699](https://github.com/SquashMerge/trellis/issues/1699)
- **Owner ruling:** name the top-level keys of `data` in each tool's advertised default output type, with field names and coarse types and no nested schemas, partly amending #1673 option B; full output schemas under `--full-output-schemas` and #1673's short descriptions are unchanged; re-pin the discovery-size test (#1698, owner, 2026-12-14); advertise the trimmed set, without the bookkeeping keys, keeping the result-bearing keys and `completeness` (owner, 2026-12-15). Explore's description says that compact answers the question and that `detail:"full"` is for provenance or proofs, and a full-detail page fits under the host's 51,200-byte output cap (#1699, 2026-12-14). The owner chose the trimmed variant on 2026-12-15, after the full key set measured +4,954 bytes against the trace's estimate of about 2 KB.
- **Date:** 2026-12-14
- **Ratification:** proposed, for ratification under the supervisor's delegation
- **Amends:** [Amendment (#1673): short descriptions, visible selectors and a flat `data` envelope](1673-short-descriptions.md#amendment-1673-short-descriptions-visible-selectors-and-a-flat-data-envelope), [Amendment (#1590): small advertised output schemas](1590-small-output-schemas.md#amendment-1590-small-advertised-output-schemas), [#1640 failures, partial results, paging and bounds](1640-explore-compact-sections.md#failures-partial-results-paging-and-bounds)

`toolVersion` is **69** (previously 68), because the advertised catalog changes. That is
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
  `properties`: the top-level keys an object `data` may carry under the full schema, read
  through every success branch, local `$ref`, `oneOf` and `anyOf`, except the bookkeeping
  keys below. Each key's type is coarse: the union of `null`, `boolean`, `object`, `array`,
  `number` and `string` that the full schema allows there, with an array's item types as
  `items:{type}`. Nothing deeper is described: no nested properties, descriptions or
  `required`. A key whose type can't be read accepts any value. This supersedes #1673's
  "no longer describes `data`'s keys" and restores #1590's rule for them, with coarse types
  and the exclusions below.
- **Bookkeeping keys are not advertised.** Seventeen keys are left out of the list, by
  the owner's choice of the trimmed variant (2026-12-15):
  - coverage: `coverage`, `coverageDiagnostics` and `scopeCoverage`;
  - documents and provenance: `documents`, `semanticDocuments`, `semanticDocumentStatus`,
    `provenance`, `semanticBases`, `semanticProducers` and `partialFiles`;
  - basis: `indexGeneration` and `indexRevision`;
  - versions: `referencesVersion`, `rulesVersion`, `rulesDiffVersion`, `rulesForVersion`
    and `metricsVersion`.

  They are the coverage, provenance, basis and version records that most answers of a
  tool carry. An agent rarely projects them, and naming them costs discovery bytes on
  every turn. Answers still carry them and the full schemas still describe them, so
  nothing a tool returns changes. Because the envelope is open, answers still validate
  against it. The result-bearing keys stay advertised, `completeness` included. The list
  is one constant, `UNADVERTISED_DATA_KEYS` in `src/mcp/output_envelope.rs`. The tests
  check that every key of every real answer's `data` is either advertised or on that list,
  so a new key can't go unadvertised by accident, and that every listed key is one that
  some tool's `data` has.
  *Amended by [#1744: the 15 older tools are removed](1744-remove-legacy-catalog.md): the list is gone, since no
  remaining tool's `data` has one of these keys.*
- **Coarse numbers.** An integer is advertised as `number`, for `data`'s keys and for the
  other named top-level fields (`schemaVersion`, `requestId`). A code-mode renderer writes
  an `@integer` comment line for every integer, and the full schemas still say integer.
  The envelope stays a superset: it still accepts every instance the full schema accepts,
  and every real answer is validated against both.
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
  Continue with that offset, `detail:"full"` and the one aspect. Default page sizes are
  unchanged (callers and callees 6). Compact answers keep the 65,536-byte frame.
- **A page always advances.** When a row is cut by bytes, it is tested as its one-aspect
  continuation would page it. When rows remain after it, that test includes the byte-cut
  labels and the `over_budget` omission. A row that doesn't fit that way is refused with
  `range_too_large`. A one-section page never answers with zero rows and its own offset as
  `nextOffset`: rather than repeat the call, it refuses the row with `range_too_large`. A
  row near the frame that fits only without the cut's metadata is therefore refused at
  `limit:2` and returned at `limit:1`, where no omission is needed. A section of a
  multi-section page may still be cut before its first row, because its one-section
  continuation then advances or refuses. The same rule applies to compact pages, at
  their own frame.
- **Measurements.** Discovery as OpenCode code mode renders it (`search({namespace:"trellis"})`,
  UTF-8 bytes, by the port in `tests/codemode-signature.mjs`): the
  default catalog goes from 18,604 to 21,730 bytes (+3,126) and `--tools explore` from
  1,256 to 1,369. The default catalog's 15 tools advertise 131 `data` keys and leave out 62,
  which are the 17 bookkeeping keys as they occur across those tools; the full key set
  would advertise 193 (before #1715's call-list `page` and `defaults`, 189 keys measured
  23,428 bytes). Per tool: describe +270 (11 keys), find
  +11 (1), search +51 (3), declaration +205 (9), outgoing +242 (10), incoming +331 (13),
  call graph +167 (7), references +329 (13), rules check +314 (13), rules explain +297
  (12), show +84 (4), endpoints +113 (5), rules diff +334 (14), rules for +112 (5), metrics
  +266 (11). Typing integers as numbers and arrays of objects as `Array<{}>` (shorter than
  `Array<unknown>`) keeps the cost down. The test pins both
  sizes: the default catalog at 21,986 bytes (256 bytes over the measured size) and
  Explore at 1,408. Composed with #1682's input envelope and #1684's producer references
  on main (b597d32f), the two measure 18,845 and 1,302 bytes (+3,279 and +113 over main's
  15,566 and 1,189), and the pins are 19,101 (256 bytes over) and 1,344 (rounded up to
  64 bytes). The advertised `trellis_incoming_calls` and `trellis_outgoing_calls`
  name #1715's `data.page` and `data.defaults`. On the 60-caller fixture, a full-detail callers page
  is 6 rows and 29,746 bytes of section at the default limit; at `limit:50` it is cut at
  10 rows, and the whole `tools/call` reply is 47,014 bytes on the wire, LF included. The
  test checks that reply against the 49,152-byte limit. Under the 65,536-byte frame alone
  the page was cut at 14 rows, with 62,749 bytes of `structuredContent`, over the host's
  cap.
- **Not changed.** The full output schemas, server-side validation, the input envelope
  (#1682), the other descriptions, the per-entry and frame budgets of `tools/list`, and
  compact Explore paging.
