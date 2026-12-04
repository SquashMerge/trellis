# Amendment (#944): compact call lists drop hints, site labels and empty-language rows

- **Issue:** [#944](https://github.com/SquashMerge/trellis/issues/944)
- **Owner ruling:** trim compact `trellis_outgoing_calls` and `trellis_incoming_calls` as #715 did for find and search, keeping full mode unchanged (owner dogfood via Claude Desktop at `toolVersion` 30, recorded on [#944](https://github.com/SquashMerge/trellis/issues/944))
- **Date:** 2026-11-12
- **Ratification:** Ratified by the supervisor on 2026-12-03 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's #944 request (trim compact outgoing/incoming calls as #715/#778 did), replacing the #528 compact-refs equality and #715 incoming shape sentence only in compact mode, as confirmed in review.
- **Amends:** [Shared schema and limits](../../mcp-readonly-pilot-contract.md#shared-schema-and-limits), [Amendment (#528): imported evidence and agent-sized responses](../../mcp-readonly-pilot-contract.md#amendment-528-imported-evidence-and-agent-sized-responses), [Amendment (#715): compact find and search, result-language scope rows](../../mcp-readonly-pilot-contract.md#amendment-715-compact-find-and-search-result-language-scope-rows), [`trellis_outgoing_calls` (W4)](../../mcp-readonly-pilot-contract.md#trellis_outgoing_calls-w4), [Incoming calls (syntax tier)](../../mcp-readonly-pilot-contract.md#incoming-calls-syntax-tier)

From the 2026-11-12 owner dogfood and the #983 refactoring analysis: compact outgoing and
incoming calls still repeated what an agent rarely reads. Each outgoing call carried its
optional name hints and an `owner@byte:N:text` site label, and an incoming answer for one
language carried four more `scopeCoverage` rows that count nothing in its searched scope.
`toolVersion` is **43** (previously 42, #1273); toolVersion 43 after #1502/#1500, which
took 41 and 42 first. Full answers are unchanged. For compact answers only, this section
wins over the #528 compact-mode bullet, the `CallItem` and `NativeCandidates` text of W4
and the shared table, and the incoming `scopeCoverage` text. It also replaces #715's
sentence that incoming `scopeCoverage` keeps its shape.

- **Outgoing calls.** With `compact:true` each call omits `displayKey` and
  `nativeCandidates`. `lines` and `calleeText` locate the call, and `callId` stays its
  identity. Hints are still chosen as for the full answer, so `warnings`, `partial`,
  `semanticStatus` and truncation are the full answer's for the same emitted calls,
  including the incomplete native coverage of a hint the full answer shows. The compact
  `documents` table lists only the emitted calls' documents, so no entry is unused; its
  refs are numbered over that table and can differ from the full answer's. Name hints,
  their `omitted` counts and site labels need the full answer.
- **Incoming calls.** With `compact:true`, `scopeCoverage` leaves out each language with
  no native tuple in the searched scope, and always keeps the searched language, the
  selected declaration's, even when it counts nothing. The store counts only that source
  set and language, so the other four rows, always zero, go. Row contents are unchanged.
  The searched scope is never shrunk: the kept row, `partial` and the
  `coverageIncomplete` warning report it, with or without callers. Callers keep every
  field but the proof detail #528 drops; `callerDisplayKey` is the caller's qualified
  label, not a byte offset, and stays.
- **Unchanged.** Identities (`symbolId`, `stableLookupKey`, `callId`, `ownerSyntaxId`,
  `targetId`), dispositions, boundaries, evidence tiers, completeness and warnings. Compact
  still omits coverage, provenance and bindings as #528 says, and never hides
  incompleteness. The lookup-candidates answer to an ambiguous `lookupKey` keeps its five
  rows, and full answers keep all five.
- **Catalog.** `CallItem` no longer requires `displayKey` or `nativeCandidates`; incoming
  data's `scopeCoverage` takes one to five rows instead of exactly five; the two
  descriptions name what compact omits; and describe's `toolVersion` constant is 43. The
  modern `tools/list` frame is 239,855 bytes and the legacy one 239,798, 38 fewer than at
  `toolVersion` 42 (239,893 and 239,836), under the 253,952-byte budget (#1376).
- **Measured.** Projection fixtures in the shapes of the dogfood answers, as complete
  JSON-RPC lines (bytes):

  | Answer | Compact before | Compact after |
  |---|---|---|
  | outgoing, default 6 calls with eight hints each (`new`, `default`, `clone`, ...) | 10,683 | 4,123 |
  | outgoing, 50 calls, hints left out by the page target | 31,089 | 24,915 |
  | incoming, default 6 semantic Rust callers | 8,153 | 6,403 |

- **Not in scope.** Outgoing calls keep source order, so generic names such as `default`,
  `new` and `clone` can fill `limit` before project calls. Only `trellis_call_graph` ranks
  project-named calls first (#778); doing so for outgoing calls needs its own ruling.
