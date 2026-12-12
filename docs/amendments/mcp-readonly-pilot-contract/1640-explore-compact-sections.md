# Amendment (#1640): compact Explore sections by default

- **Issue:** [#1640](https://github.com/SquashMerge/trellis/issues/1640)
- **Owner ruling:** [#1640](https://github.com/SquashMerge/trellis/issues/1640) calls for compact Explore sections by default, per-row freshness and proof status, and a full-detail opt-in with the existing bounds.
- **Date:** 2026-12-10
- **Ratification:** proposed, for ratification under the supervisor's delegation
- **Amends:** [#1584 input](1584-explore.md#session-selection-and-input), [#1584 output](1584-explore.md#closed-output-and-rows), [#1584 fit](1584-explore.md#admission-hints-and-fit)

## Input and compatibility

`trellis_explore` accepts optional `detail:"compact"|"full"`. Omission means
`"compact"`; null and values outside this enum fail `invalid_request`.
`detail:"full"` returns the post-[#1639](1584-explore-lookup-failures.md) Explore
result, with the same DTOs, evidence closure, ordering, fit and cursors. `detail`
affects calls, independently of the `--full-output-schemas` advertisement flag.
Both advertise the input with its default. `toolVersion` is **61**.

## Compact sections

The envelope and `data` retain the same shape. Resolution and ambiguity keep the
same candidate keys, identities, ordering and paging. Sections retain `aspect`,
the same row tags and order, `meta` and `page`. The compact forms keep:

| Rows | Compact fields |
|---|---|
| Declaration | Document key, display and stable lookup keys, lines, freshness; declaration syntax ID, name, kind, role, lookup key and byte range. |
| Incoming and outgoing calls | Call and owner syntax IDs, inline document key, lines, call range, callee text and its clipping flag when present. Incoming also keeps caller display key and role, name-match basis and `bindingMatch` (including `noTarget`). Both keep `disposition` (including `unresolved`), `boundaryReason`, `targetId`, `evidenceTier` and effective `freshness`. A known current internal or external declared target keeps its navigation identity; unresolved outgoing hints retain their name, document, syntax ID, range and sample limits. |
| Membership and configured dependencies | Document and layer identities, layer names, and app identities; app navigation keeps the name, kind, manifest, roots and entries. Configured dependency rows keep both layer and app contexts. |
| References and observed users | Direction or user role, selected file, source and destination identities, relation and site counts, and sampled sites with their identifiers, paths/ranges/lines, roles, spelling, kinds, mapping, target and target reason. Keep effective site freshness, edge freshness, and explicit `disposition:"unresolved"` with the reason for an unresolved reference. Module support rows keep module identity; external package rows keep package identity, ecosystem and manifest/catalog locations. |
| Governance and rule-check rows | Per-path assignments, verdict groups, access rules, roles, exceptions and diagnostics. Rule instances and test-only rows keep rule and target/destination identities, layers, statuses, exception and unresolved reasons, reference counts, constraints and omitted-evidence counts. Their evidence samples keep identifiers, locations, relationship kind, resolution reason and freshness; provenance and binding proof material are omitted. Unassigned keeps its identity; external package support keeps identity, ecosystem and manifest/catalog locations. |
| Endpoints, handlers and endpoint sites | Complete structural location and identity, route method and template, handler and caller locations, client confidence (including `unresolved`) and call-site samples/counts. |
| Source | Path, line numbers, text and freshness; the source metadata still carries the content hash and line bounds. |

Detailed proofs, bindings, native document/provenance/coverage tables and
semantic-basis tables are sent only in full mode. Navigation identities describe
the admitted index, not necessarily the current working file. Freshness keeps
the effective row label (`fresh`, `possiblyStale`, or `stale` where reported);
a fresh structural location is not semantic proof of a target. Where a
reference edge or rule decision aggregates evidence, its label reflects the
projection and its retained samples; sample labels remain individually visible.

Section metadata keeps labels, call root and name-match caveats and the caller
and external-call exclusion counts. It keeps directional reference counts and
limitations, rule counts and limitations, governance policy (once per section
with an emitted governance row), endpoint extraction and source metadata.
It drops coverage/detail tables; warnings retain codes and messages without
provenance references. Section and envelope `partial`, `truncated` and
`truncationReason` continue to describe the actual retained answer.

## Failures, paging and bounds

Either detail mode can return the same typed validation, admission, read, and
bound failures. This includes #1639's guidance (`not_found` with accepted kinds
and near misses, and `unsupported_target` with the available alternative).
Failures have no success data. An attempted read that fails does not become an
omission or a successful partial section.

The requested projection is fitted before serialization under the same work,
deadline, limit, sample, source and frame bounds. Compact pages may include a
longer prefix within the byte budget; the totals and ordering are the same.
Use the reported `nextOffset` with the same detail, one explicit aspect and the
same `expectedBasis` to continue; offset at the total returns the terminal page,
and offset past it fails `range_too_large`. `over_budget` retains the resumable
offset and remaining count, and required rows that cannot fit alone keep the
typed refusal. The row/sample limits (including `limit` 1–50), 24,576-byte
architecture page target with its lone-row exception, 200-line/16,384-byte
source cap, 65,536-byte JSON-RPC frame cap including LF, and 512-byte text
summary cap are unchanged. Neither advertised catalog budget is raised.
