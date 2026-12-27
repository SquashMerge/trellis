# Amendment (#1672): slim compact Explore and call-graph rows

- **Issue:** [#1672](https://github.com/SquashMerge/trellis/issues/1672)
- **Owner ruling:** The owner approved building [#1672](https://github.com/SquashMerge/trellis/issues/1672) on 2026-12-13: hoist per-row constants to the section, drop IDs, ranges and fresh freshness fields from compact rows, and move reference limitations and app, layer and configuration identity to full detail, so that a `limit:50` section stays well under a host's tool-output cap.
- **Date:** 2026-12-13
- **Ratification:** Ratified by the supervisor on 2026-12-13 under the owner's amendment-ratification delegation (2026-11-08); it extends the owner's #1640 compact-row ruling and #1671's caller keys, and implements the owner-approved #1672 (2026-12-13), as confirmed in Prime's and Prime2's source reviews.
- **Amends:** [#1640 default compact rows and metadata](1640-explore-compact-sections.md#default-compact-rows-and-metadata), [#1671 caller lookup keys](1671-lookup-text-module-paths.md#caller-lookup-keys), [Amendment (#665): agent-sized call graphs and call lists](../../mcp-readonly-pilot-contract.md#amendment-665-agent-sized-call-graphs-and-call-lists), [Amendment (#715): compact find and search, result-language scope rows](../../mcp-readonly-pilot-contract.md#amendment-715-compact-find-and-search-result-language-scope-rows)

`toolVersion` is **65** (previously 64, [#1671](1671-lookup-text-module-paths.md)),
because the Explore and call-graph output schemas change. Tool descriptions and
code-mode discovery bytes are unchanged. The tool sets, their entries and their order are unchanged.

In the 2026-12-13 benchmark trace a compact Explore caller row was about 980 bytes,
mostly values every row repeated: the root target, source set, call and owner IDs,
byte ranges and freshness. A `limit:50` section reached the 51,200-byte output cap of
one host, which cut 13 calls. This amendment keeps compact rows to what an agent acts
on and writes shared values once. **`detail:"full"` Explore rows and
`compact:false` call graphs are unchanged**: full detail stays the inherited DTO
([#1640](1640-explore-compact-sections.md#input-and-compatibility)).

*Amended by [#1684: add reference rows to Explore and a separate reference sample and coverage to the graph in both detail modes](1684-producer-references-in-native-gaps.md).*

## Section defaults

A compact Explore section's `meta` adds `defaults`, an object, when its page has rows
with a field listed below. For each listed field, `defaults` holds the value most of
the page's rows of that type carry, the first such value in row order on a tie, when at
least two rows carry it; a value only one row carries stays on that row. A row whose
value equals the default leaves the field out; a row with another value keeps it. So a
field listed for a row type and absent from such a row has the section's default
value. A field another row type of the same page already defaulted keeps that default.
Each listed field is one its row type always carries, and a reader restores a default
only into the fields listed for that row's type: a default never adds a field a row
does not have (an unresolved reference row has no evidence tier).
Defaults are computed over the fitted page, as every other compact value is, so the
same row on two pages can state different fields: rows from different pages compare
once each page's defaults are applied.

| Row type | Fields in `meta.defaults` |
|---|---|
| `incoming_call` | `callerRole`, `calleeText`, `disposition`, `boundaryReason`, `evidenceTier`, `freshness` |
| `outgoing_call` | `path` (always the root's file), `boundaryReason`, `evidenceTier`, `freshness` |
| `declaration` | `evidenceTier` and `freshness` (at `value`), `kind` and `role` (at `value.declaration`) |
| `reference_production`, `reference_test`, `observed_user` (at `value`) | `evidenceTier`, `freshness`, `source`, `target` |
| `reference_unresolved` (at `value`) | `freshness`, `source` (it has no evidence tier or target) |
| `membership` | `app`, `layer`, `freshness` |

*Amended by [#1852: more fields have a default, and a quiet value needs none](1852-short-compact-answers.md#written-once).*

Document and identity keys share `sourceSetId` and `language` the same way. A key is an
object with a `path` or `package` at one of these places, and nowhere else:

| Row type | Keys |
|---|---|
| `incoming_call`, `outgoing_call` | the row, its `target`, each `nativeCandidates.items[]` |
| `declaration`, `membership` | the row |
| `reference_module`, `reference_external_package` | `value.identity` |
| `reference_production`, `reference_test`, `observed_user` | `value.source`, `value.target`, each `value.sites[].target` |
| `reference_unresolved` | `value.source`, `value.site.target` |

The most common `sourceSetId` and the most common `language` across the page's keys go
in `defaults` when two or more keys share it, and a key whose value equals one leaves it
out. So a key without a `sourceSetId` or `language` has the default. A reader restores
the row fields first, then the keys: an outgoing call's row is a key by the `path` its
row default restores. Checker,
governance and endpoint rows are untouched, and a ready-made request such as a checker
row's `nextCall` ([#769](../../mcp-readonly-pilot-contract.md#amendment-769-rules-tools-point-to-the-next-call)) is never compacted: its
`arguments` stay complete and work as given.

So `freshness` is one section-level marker, and a row states its freshness only when
it differs. A reference site states its freshness only when it differs from its
edge's, which is still the least fresh among the edge's projection and samples.

## Compact rows

This replaces the Declaration, Calls, Membership and References rows of #1640's table.
Other rows are unchanged.

| Rows | Kept fields |
|---|---|
| Declaration | `path` (with `sourceSetId` and `language` when not the defaults) and `value` with the stable key, lines, evidence tier and freshness, and its declaration's syntax ID, name, kind and role. The display key, short lookup key and byte range are full-only. |
| Calls | `path` and `line` (the first line of the call) of the call site; `calleeText` and its clipping flag where present; `disposition`, `boundaryReason`, `evidenceTier` and effective freshness. Incoming also keeps `callerLookupKey`, `callerRole` and `bindingMatch` (including `noTarget`). A declared target the reader identifies is `target`, an internal one as `{kind:"internal",syntaxId,path}`; a target that is the section root (`meta.native.root`) is left out, so a caller bound to the root carries none. A `targetId` with no `target` that is not the root stays. Outgoing name hints (`nativeCandidates`) appear only on a call with no identified target, where they keep names, syntax IDs, paths and the original sample and omission fields. Call and owner syntax IDs, ordinals, the call and callee byte ranges, the document key, the name-match basis (`meta.native.incoming.match.basis`) and `targetId` beside a `target` are full-only. |
| Membership | `path`, `app` (the app's name, or null) and `layer` (the layer's name, or null). App and layer identities, their configuration descriptors and the app's kind, manifest, roots and entries are full-only; `meta.rules.rulesFile` still names the configuration. Configured dependencies are unchanged. |
| References and observed users | Direction or user role, source and destination identities (with the shared `sourceSetId` and `language` left out, and a module named by its `path` without its syntax ID), the site count, the nonzero relation kind counts, and sampled sites. A site keeps `line`, `relationKind`, `spelling`, `mapping`, `ownerLookupKey` (the owner's stable key, or its syntax ID without one), `targetReason` when not null, and a target as `{syntaxId,line}`, adding its `path` only when the site's target is in another file than the edge's target. The row's `file` (its edge's source for `out`, target for `in`) and a site's call ID, caller, owner identity, byte range and role are full-only. An observed user's member target is `{kind,name}`. An unresolved row keeps its reason and `disposition:"unresolved"`. Module and external package support rows are unchanged, apart from the shared `sourceSetId` and `language`. |

*Amended by [#1684: keep producer reference provenance and known origin on reference and observed-user displays](1684-producer-references-in-native-gaps.md#explore-and-architecture-display).*

The incoming `callerLookupKey` of
[#1671](1671-lookup-text-module-paths.md#caller-lookup-keys) is the caller's only
handle in a compact row: the row carries neither `callerDisplayKey` nor
`ownerSyntaxId`. The key's syntax ID fallback still names a caller with no stable key.

*Proposed amendment [#1700: compact rows](1700-call-list-paging.md#compact-rows) gives `trellis_incoming_calls` and `trellis_outgoing_calls` these compact call rows, with `data.defaults`.*

*Amended by [#1852: shorter rows in Explore](1852-short-compact-answers.md#rows).*

*Amended by [#1957: files that use a target, and how many are missing](1957-importing-files-first.md).*

## Compact metadata

Each compact reference header (`meta.references.out`, `in` and `users`) replaces
`limitations` with `limitationCodes`, one short code per limitation in the same order:
`structuralConventions`, `rustNames`, `javascriptNames`, `pythonNames`, `javaNames`,
`partialFiles` (some files could only be partly read; `partialFileCount` counts them),
and `syntaxOnly` (no selected producer) or `semanticBindings` (selected producer
bindings, with historical sites keeping their claims). A limitation without a code
keeps its text. The texts are full-only. Every other #1640 metadata rule holds.

*Amended by [#1684: keep `meta.referenceCoverage` and `meta.referenceProvenance` for declaration callers and callees in both detail modes](1684-producer-references-in-native-gaps.md#explore-and-architecture-display).*

*Amended by [#1852: one `limits` list per reference header, and proofs in full detail only](1852-short-compact-answers.md#metadata).*

## Compact call graph

With `compact:true`, `trellis_call_graph` keeps the #665 and #715 compact graph with
these changes:

- **Nodes.** Each node declaration keeps `syntaxId`, `stableLookupKey`, `name`,
  `kind`, `path` (in place of `document`) and `role`. The short `lookupKey` and the
  byte `range` are full-only.
- **Edges.** Each edge keeps `from`, `to`, `visit`, `resolution`, `boundaryReason`,
  `callSiteCount`, `effectiveFreshness`, `historicalFreshness` and `projection` where
  present, and its `call` keeps only `spelling` and `spellingTruncated`. The call's
  ID, owner syntax ID (always the edge's `from`), ordinal and ranges are full-only.
  An absent effective or historical freshness is null.
- **Defaults.** `result` adds `defaults`: the most common value of each node's
  `sourceSetId`, `language`, `role` and `kind`, and of each edge's `boundaryReason`,
  `callSiteCount`, `effectiveFreshness` and `historicalFreshness`, the first on a
  tie and only when two or more share it, as for Explore. A node or edge whose value
  equals the default leaves the field out.

*Amended by [#1852: an edge whose call sites are all in macros has `inMacro`](1852-short-compact-answers.md#calls-inside-a-macro).*

Nodes, edges, visits, frontiers, `omitted`, `hints`, warnings, `partial` and
`truncated` are still those of the full answer for the same request, and the byte fit
still uses the compact frame. The full output schema's compact node, call and edge
variants and `result.defaults` say so, and `result.defaults` describes how an omitted
field takes its value; full edges still require `boundaryReason` and `callSiteCount`.
Explore's full output schema describes the same rule on its `sections`.

## Bounds and measurement

Fitting, paging, `compact >= full` rows per page, totals, the 24,576-byte architecture
page target, the 65,536-byte frame, the 512-byte summary and the catalog budgets are
unchanged.
