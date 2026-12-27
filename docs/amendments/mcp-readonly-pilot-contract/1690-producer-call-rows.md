# Amendment (#1690): list producer calls beside the native calls

- **Issue:** [#1690](https://github.com/SquashMerge/trellis/issues/1690)
- **Owner ruling:** the design, accepted with the owner's rulings of 2026-12-16/17 on [#1728](https://github.com/SquashMerge/trellis/pull/1728). This is slice 4 of it: D1 to D5 for the producer-call segment.
- **Date:** 2026-12-21
- **Ratification:** Ratified by the supervisor on 2026-12-21 under the owner's amendment-ratification delegation (2026-11-08); it implements slice 4 (C1, C2, C6, and D1–D5 for producer calls) of the owner-approved #1690 design.
- **Amends:** [#1690 one stream per relation](1690-producer-calls-and-paging.md#one-stream-per-relation), [#1690 standalone call lists](1690-producer-calls-and-paging.md#standalone-call-lists), [#1690 Explore](1690-producer-calls-and-paging.md#explore), [#1690 the graph's handoff](1690-producer-calls-and-paging.md#call-graph-a-pinned-per-subject-handoff), [#1690 catalog](1690-producer-calls-and-paging.md#catalog), [#1795 the answer's rows](1795-textual-completeness.md#amendment-1795-a-textual-status-for-incoming-calls), [#1790 the marker](1790-list-status-on-first-row.md#the-marker), [#1790 notes](1790-list-status-on-first-row.md#notes)

Producer calls are defined in
[contract-v1's #1690 amendment](../contract-v1/1690-producer-calls.md#producer-calls).

## The stream

A relation's stream has three segments: the native calls, the producer calls, then the
producer references. The two producer segments use the same order within a subject: source
path, language, start and end, then target language, path and syntax ID. `offset` and `limit`
count rows of all three, and `segment:"producer"` is the last two. Paging, ends, fit, the
read bound and the basis rules are otherwise unchanged.

## Call lists

Producer calls are rows of `data.callers` and `data.calls`, after the native rows. Each has
`evidenceTier: "producer"` and `use: "call"`, and none has `callId`, `ordinal`, `binding`,
`bindingMatch` or a disposition.

- **Full rows** carry the document, revision, range, `lines`, `calleeText`,
  `ownerSyntaxId`, target document and syntax ID, `expansion`, `freshness`, projection,
  origin and `provenanceId`. An incoming row also carries `callerLookupKey` and `callerRole`.
- **Compact rows** carry `path`, `sourceSetId`, `language`, `line`, `calleeText`,
  `freshness`, origin, and `expansion` as `{origin, trigger}` with the trigger's kind. An
  incoming row has `callerLookupKey` (the caller's syntax ID when it has no stable key) and
  `callerRole`; an outgoing one has `target`. Like a compact native row, it carries no proof.
  It writes every value out, so `data.defaults` never applies to it.
- **`data.producerCalls`** is `{total, omitted, provenance}`. `total` counts the whole
  segment on every page and `omitted` its rows not on this page. `provenance` holds the
  proofs of the page's rows; a compact answer leaves it out.
- **`data.references`** now counts and lists producer references only. Each item adds
  `use: "reference"` and, when known, `expansion`.

`list`, `bindingMatches`, `boundSites`, `unprovenSites`, `gapDocuments`, `causes` and
`status` keep their native meaning.

#1790's `list` marker rides on the page's first call row, native or producer. That includes a
page that starts among the producer calls, and a `segment:"producer"` page. A page without a
call row, such as one of `data.references.items` only, carries none. It still appears at most
once on a page, and its fields still describe the native calls. #1790's other rules are
unchanged. Its "Nowhere else" bullet, about pages in the producer segment, now applies only to
pages without a call row.

When a relation has producer calls, the completeness `note` ends with "N producer calls
also listed, not counted" ("1 producer call also listed…"), on every page of a
call list and in Explore. The clause is left out if it would take the note past its 640 bytes,
which only counts near 2^53 can do. A `complete` note then says "native": "All N native name-matched
call sites are bound…".

*Amended by [#1690: calls a macro expansion generates are listed at the macro](1690-generated-use-rows.md).*

*Amended by [#1852: a producer call written in a macro call has `inMacro`](1852-short-compact-answers.md#calls-inside-a-macro).*

## Gap candidates

A `gapCandidates` row whose place is exactly the callee of a producer call of the same
subject, in the answer's scope and at its basis, also carries `producerCall: true`: the
candidate and that call are one site. The row stays listed and still counts in
`gapDocuments` and `causes`, and `status` is unchanged, since the document's other unmeasured
source is still unread. When the lookup can't be finished within the call's existing bounds,
the flag is left out, and its absence proves nothing.

The flag's bytes are not charged to the candidate list's 2,048; they still count towards the
response cap.

## Explore and the graph

- **Explore.** A declaration's callers and callees sections list producer calls as typed
  `producerCalls` rows between the native rows and the `references` rows, in the call lists'
  full or compact form. `total` counts all three. `meta.referenceProvenance` also holds the
  proofs of full producer-call rows.
  *Amended by [#1966: `callers` also lists a function's other uses](1966-uses-in-callers.md#rows).*
  *Amended by [#1972: every page says how the whole list stands, and why](1972-call-list-status.md#the-order-of-callers).*
- **The call graph** adds `data.producerCalls: {total, omitted, items, provenance}`, a
  bounded sample in the full form, each item with its `subjectSyntaxId`. Each subject's calls
  are sampled before its references. The handoff's `offset` and `total` count both. Nodes,
  edges, `callSiteCount` and the frontiers stay native.

*Amended by [#1852: shorter compact rows in Explore, and `inMacro` on edges](1852-short-compact-answers.md#rows).*

## Status and catalog

- Each language's `semantic.sites`, in `describe` and in the scope rows, adds
  `producerCalls`, and so do the CLI and HTTP status.
- `toolVersion` is **77**, the batch value the supervisor assigned. The catalog fixtures are
  re-blessed. The response, request and catalog caps are unchanged.
- The call tools' sentences are shorter, so the default catalog's discovery stays within its
  unchanged pin of 19,101 bytes, at 19,080. The lists page "calls, then references", and the
  graph's `producerHandoff` pages "producer rows", which are its calls and its references. The
  three tools say "one of `symbolId` or `lookupKey`"; their inputs still take exactly one.
- The standalone tools' full schemas type producer-call rows closed. Explore's full schema
  leaves them open, as it does its native call rows, within the entry's 12,288 bytes.
