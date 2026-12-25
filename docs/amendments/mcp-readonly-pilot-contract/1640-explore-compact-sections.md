# Amendment (#1640): compact Explore sections by default

- **Issue:** [#1640](https://github.com/SquashMerge/trellis/issues/1640)
- **Owner ruling:** [#1640](https://github.com/SquashMerge/trellis/issues/1640) requests compact Explore sections by default, with per-row freshness and proof status, and a full-detail opt-in under the existing bounds.
- **Date:** 2026-12-10
- **Ratification:** Ratified by the supervisor on 2026-12-12 under the owner's amendment-ratification delegation (2026-11-08): it implements #1640, which the owner approved as a benchmark fix (2026-12-10). Text cleared by Prime at 83253c83 (PR #1667)
- **Amends:** [#1584 input](1584-explore.md#session-selection-and-input), [#1584 output](1584-explore.md#closed-output-and-rows), [#1584 fit](1584-explore.md#admission-hints-and-fit)

## Input and compatibility

`trellis_explore` accepts optional `detail:"compact"|"full"`. Omission means
`"compact"`; null and all other values fail `invalid_request`. `detail:"full"`
returns the post-[#1639](1639-explore-lookup-failures.md) output, with its existing
evidence closure, ordering and page fitting. Both catalogs advertise the input
default; `--full-output-schemas` controls schema advertisement independently.
`toolVersion` is **61**.

## Default compact rows and metadata

The success envelope, data, section and page shapes are unchanged. Resolution and
candidate paging are unchanged. Each row keeps its tag and position in the
underlying relation. Compact sections retain:

| Rows | Kept fields |
|---|---|
| Declaration | Inline document key; stable and display keys, lines, evidence tier and freshness; declaration syntax ID, name, kind, role, lookup key and byte range. |
| Calls | Call and owner syntax IDs, inline document key (`document` replaces the numeric `doc`), lines, call and callee ranges, callee text and clipping flag where present. Incoming also keeps the caller key and role, name-match basis and `bindingMatch` (including `noTarget`). Both retain `disposition` (including `unresolved`), `targetId`, `boundaryReason`, `evidenceTier` and effective freshness. When the reader identifies a declared target, keep its internal document and syntax ID or external symbol identity as `target`. Those selectors inherit the call's boundary and freshness; they are not proof of a call edge. Outgoing hints keep names, syntax IDs, inline document keys, ranges and the original sample/omission fields. |
| Membership and configured dependencies | Document, layer and app identities and names; app references keep their kind, manifest, roots and entries. Configured dependencies keep both layer and app contexts. |
| References and observed users | Direction or user role, selected file, source and destination identities, relation and site counts, and sampled sites (identities, path or owner context, ranges, lines, roles, spelling, relation kind, mapping, target and target reason). An unresolved row keeps its reason and `disposition:"unresolved"`. Module and external package support keep their identities; packages keep ecosystem and manifest/catalog locations. |
| Governance | The per-path assignments, reference verdict groups, access rules, roles, exceptions and diagnostics. The common policy and limitations move to `meta.rules.governance`, present once when the page emits governance rows; the configuration descriptor stays in `meta.rules.rulesFile`. |
| Checker | Rule, target and destination identities, layers, verdicts, exceptions, unresolved reasons, reference counts, constraints, omitted-evidence counts and existing explain hints. Retained evidence samples keep identities, locations, relation kinds, resolution reasons and freshness. Unassigned and external package support retain their identities and package locations. |
| Endpoints, handlers and endpoint sites | The structural DTO fields, including method and template, handler and caller locations and keys, client confidence (including `unresolved`), site samples and original totals. |
| Source | Path, line numbers, byte range, text, evidence tier and freshness; `meta.source` retains the content hash and line bounds. |

*Amended by [#1684: append reference rows to declaration caller and callee sections](1684-producer-references-in-native-gaps.md#explore-and-architecture-display).*

*Proposed amendment [#1671: caller lookup keys](1671-lookup-text-module-paths.md#caller-lookup-keys) replaces `callerDisplayKey` with `callerLookupKey` in compact incoming calls.*

*Proposed amendment [#1672: slim compact rows](1672-slim-compact-rows.md) replaces the Declaration, Calls, Membership and References rows and adds section `meta.defaults`.*

*Amended by [#1852: shorter rows, the checker's and governance's included](1852-short-compact-answers.md#rows).*

Structural locations are `fresh` at the admitted index, not necessarily in the
working tree, and do not imply semantic proof. Calls retain their effective
freshness unchanged. Reference and checker rows that aggregate evidence retain
the least fresh label among the row's projection and samples (`fresh`,
`possiblyStale` or `stale`); samples keep their own labels. This does not attest
unsampled evidence.

Compact metadata keeps root and name-match context, caller and external-call
exclusion counts, reference and rule counts and limitations, endpoint extraction
and source metadata. Where the full headers list `partialFiles`, compact headers
keep `partialFileCount`. Warnings keep codes and messages without provenance
references; `semanticStatus` retains pending-language status. Detailed proofs,
bindings, coverage and provenance tables, document tables and semantic bases
are full-only.

*Amended by [#1684: retain separate reference coverage and proof metadata in compact and full detail](1684-producer-references-in-native-gaps.md#explore-and-architecture-display).*

*Proposed amendment [#1672: compact metadata](1672-slim-compact-rows.md#compact-metadata) gives compact reference limitations as codes.*

*Amended by [#1852: warnings are codes, and metadata is one status with its counts](1852-short-compact-answers.md#warnings-are-codes).*

## Failures, partial results, paging and bounds

Both modes keep typed validation, admission, read and bound failures, including
#1639's `not_found` lookup guidance and `unsupported_target` alternatives. A
failure has no success data. An attempted read that fails does not become an
omission or a successful partial section. `partial`, `truncated`,
`truncationReason` and existing counts reflect the answer actually retained.

The chosen projection is fitted under the same bounds and order. Compact pages
can fit a different prefix within the same byte budget; totals are unchanged.
Continue with `nextOffset`, the same detail, one explicit aspect and the same
`expectedBasis`. Offset equal to the total is terminal; offset past it yields
`range_too_large`. A composite byte cut retains the `over_budget` omission
with the resumable offset and remaining count. A required row that cannot fit
alone keeps the typed refusal. Existing work/deadline and sample bounds remain,
as do `limit` 1–50, the 24,576-byte architecture page target with its lone-row
exception, the 200-line/16,384-byte source cap, the 65,536-byte JSON-RPC frame
cap including LF, and the 512-byte text summary cap. Catalog budgets are unchanged.
*Amended by [#1698: `data`'s top-level keys and a full-detail Explore frame](1698-data-keys-and-full-detail-bound.md): a `detail:"full"` answer is fitted under a 49,152-byte frame, below a host's 51,200-byte output cap, and cut there with `nextOffset` and the `over_budget` omission.*
