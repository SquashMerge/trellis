# Amendment (#1852): short compact Explore answers, a text-mode page, and calls in macros and closures

- **Issue:** [#1852](https://github.com/SquashMerge/trellis/issues/1852), a slice of [#1744](https://github.com/SquashMerge/trellis/issues/1744)
- **Owner ruling:** on 2026-12-23 the owner approved [#1852](https://github.com/SquashMerge/trellis/issues/1852)'s four cuts (facts written once, internal IDs and byte ranges only in full detail, short evidence samples, and a smaller page with `--text-results`) and the two added call facts, and directed that a compact answer keep every signal and leave its explanation to `detail:"full"`. A ready-made `nextCall` stays complete
- **Date:** 2026-12-23
- **Ratification:** ratified by the supervisor under the owner's delegation, 2026-12-24
- **Amends:** [#1584 closed output and rows](1584-explore.md#closed-output-and-rows), [#1584 metadata](1584-explore.md#exact-metadata-and-closure), [#1584 admission and fit](1584-explore.md#admission-hints-and-fit), [#1640 compact rows and metadata](1640-explore-compact-sections.md#default-compact-rows-and-metadata), [#1672 section defaults](1672-slim-compact-rows.md#section-defaults), [#1672 compact rows](1672-slim-compact-rows.md#compact-rows), [#1672 compact metadata](1672-slim-compact-rows.md#compact-metadata), [#1674 the summary](1674-answer-completeness.md#the-summary), [#1684 Explore display](1684-producer-references-in-native-gaps.md#explore-and-architecture-display), [#1690 Explore and the graph](1690-producer-call-rows.md#explore-and-the-graph), [#1690 call lists](1690-producer-call-rows.md#call-lists), [#1744 metrics rows](1744-explore-metrics.md#rows-metadata-and-labels), [#1744 workspace declaration](1744-explore-workspace-target.md#declaration), [#1825 text results](1825-text-results.md#amendment-1825-whole-results-in-the-text-opt-in), [#1856 Explore](1856-references-no-file.md#explore), [compact call graphs](1672-slim-compact-rows.md#compact-call-graph), [outgoing calls (W4)](../../mcp-readonly-pilot-contract.md#trellis_outgoing_calls-w4), [incoming calls](../../mcp-readonly-pilot-contract.md#incoming-calls-syntax-tier)

`toolVersion` is **85** (previously 84, #1855).

**`detail:"full"` Explore answers and the single-purpose tools are unchanged**, apart from the
new `inMacro` and `inClosure` markers, the `callerLookupKey` of a caller that is a closure
(below), and one note: the last page of a callee list that leaves out closure calls (#1855) and
was read without `expectedBasis` also says to pass it, to count every listed site. The rules here are for compact Explore answers, where they
replace what #1640, #1672, #1744 and the others say about the same field. Rows, order,
counts, totals, completeness status and omissions are those of the full answer.

*Amended by [#1957: files that use a target, and how many are missing](1957-importing-files-first.md).*

## A missing field

A field that a compact answer leaves out, and that `meta.defaults` doesn't have, has nothing to
report. The description of `trellis_explore` says so, and the test
`code-mode discovery of the default and explore catalogs stays small` in
`tests/mcp-catalog-sdk.test.mjs` pins the sentence. Left out are:

- null, and empty lists and objects, except the nulls that a rule below keeps;
- `freshness:"fresh"`, `boundaryReason:"none"` and `disposition:"resolved"`;
- `partial:false`, `catchingUp:false`, a null `truncationReason`, and empty `warnings` and
  `semanticStatus`, in the envelope and in a section's labels. Of the envelope's fields,
  `schemaVersion`, `requestId`, `workspace`, `basis`, `data` and `truncated` are always there.

Four rules keep this exact:

- When `meta.defaults` has a field, a row that differs writes its value, even a quiet or null
  one. So a reader applies the defaults first, and only then reads a missing field as quiet.
- A reference site's freshness is written exactly when it differs from its edge's (#1672).
- Any other `false` or zero is written, unless a rule below says otherwise.
- `nextCall` is never shortened, and neither are candidates.

"Missing" can't tell "nothing to report" from "this build doesn't report it". `toolVersion`
does: a field in this contract at the build's version is reported by that build.

## Warnings are codes

A compact warning is `{code}` or `{code,count}`, without `message` or `provenanceId`. A
section's codes are the envelope's when it is the only section. With several, each section
keeps its own labels, but only those that report something. `semanticStatus` is on the
envelope only.

*Amended by [#2046: what `callers` says after an edit](2046-answers-after-an-edit.md).*

| Code | Meaning | Count |
|---|---|---|
| `unprovenSites` | listed sites whose target isn't proved | sites |
| `unprovenMentions` | callers: places in unmeasured source spell the name | documents |
| `unreadSource` | callers: source that could hold a call wasn't read (`unread`, `include`) | documents |
| `unmeasuredSource` | another list, the checker, metrics or a language: source was only partly measured | documents |
| `macroText` | callers: the gaps left don't spell the name in code: other macro text, the name in a string, or a followed include. Never beside the two codes above | documents |
| `unverifiedInclude` | callers: an `OUT_DIR` include wasn't verified, so the file it includes could hold a call. This is beyond the `textual` claim (#1795) | documents, whatever else they hold |
| `earlierSitesUncounted` | callers and callees: this is the last page, read without `expectedBasis`, so the sites of earlier pages aren't in its counts and it can't prove the whole list. Pass `expectedBasis` to count them all (#1700) | none |
| `closureCallsLeftOut` | callees: calls in closures that no named function links to the target aren't in the list (#1855). On the last page | calls |
| `closureTarget` | callers: the target is a closure, which no call names. Ask for the callers of the function that contains it, if there is one (#1855) | none |
| `observedOnly` | rules, endpoints, metrics and structure report what the index holds, not a whole relation; for an endpoint's call lists, which function handles it | none |
| `unjudgedReferences` | rules: unresolved references that access rules didn't judge | references |
| `unjudgedEndpointCalls` | rules: endpoint calls that access rules didn't judge, as their endpoint is unresolved | calls |
| `unjudgedCalls` | rules: calls that access rules didn't judge, as their inheritance isn't proved | calls |
| `unreadManifests` | rules: build manifests that couldn't be read, so they detect no app | manifests |
| `unprovedManifests` | rules: Cargo manifests not read, or not proved to be a workspace package, whose declarations weren't judged | manifests |
| `unreadRulesFiles` | rules: nested rules files not read, as the file above absorbs their workspace | files |
| `staleEvidence` | a row, or a document the section read, rests on evidence that isn't current | none |
| `staleTarget`, `bindingAmbiguous`, `syntaxOnly` | as before | none |
| `noFileSelected` | `paths` left a relation no file to search (#1856), or left `source`, `declaration` or a symbol's `rules` no file of the target to read (#1863) | none |
| `indexEmpty` | a relation had no file to search, because the index has none, with or without `paths` (#1863) | none |
| `coverageIncomplete` | partial for a reason no other code gives | none |

*Amended by [#2046: what `callers` says after an edit](2046-answers-after-an-edit.md).*

*Amended by [#2088: uses it can't list after an edit](2088-uses-left-out-after-an-edit.md).*

- **Every partial section has a code**, or is truncated, which `truncated`,
  `truncationReason` and `page.nextOffset` say. `coverageIncomplete` is left out when
  `unprovenMentions`, `unreadSource`, `unmeasuredSource`, `macroText` or `unverifiedInclude`
  says it more exactly.
- `observedOnly` comes with every rules, endpoints and metrics section, except the rules of a
  symbol or of a file that isn't indexed. It also comes with an endpoint's `declaration`,
  `callers` and `callees`, and with a structure section whose references are partial. So it is
  no news by itself. What the answer counts as not read or not judged has its own code beside
  it. An endpoint's `callees` can be `complete` for the handler that was found: the code is
  about finding it.
  *Amended by [#1972: every page says how the whole list stands, and why](1972-call-list-status.md#an-endpoints-callees).*
- Neither `closureCallsLeftOut` nor `closureTarget` comes with `noFileSelected` or
  `indexEmpty`: nothing was searched. The list's `completeness.truncated` is then false in full
  detail.
- The relation `noFileSelected` or `indexEmpty` concerns has that code in its `limits`. A
  section that had no file of the target to read has no `limits`. With several sections, its own
  `meta.labels.warnings` has the code; with one, the envelope's `warnings` does.
  *Amended by [#1863: an empty index, and sections that `paths` leave empty](1863-explore-empty-paths.md#compact-answers).*
- Counts of the same code add up across an envelope's sections. A document that several
  sections count is counted once for each.
  *Amended by [#1972: every page says how the whole list stands, and why](1972-call-list-status.md#the-reasons).*

## Written once

`meta.defaults` (#1672) also takes these fields. A default needs two rows, or two
keys, that share it, as before. The page's rows are shortened first, by the rules below. A
reader first adds the fields of each row type, only to rows of the type they are listed for,
and then `sourceSetId` and `language` to every key.

| Row type | Fields |
|---|---|
| every row | the row's `type` |
| `incoming_call` | `bindingMatch` |
| `declaration` | `path` |
| `metric` | `path`, `kind`, `role` |
| `source_line` | `evidenceTier` |
| `rule_instance`, `rule_test_only` | `rule`, `status`, `sourceLayer`, `destinationLayer`, `target` |

*Amended by [#1966: defaults of `use` rows](1966-uses-in-callers.md#what-stays-the-same).*

- `sourceSetId` and `language` are shared by every key in the page's rows, checker, governance
  and endpoint rows included. A key is an object with a `path`, a `package` or a
  `callerLookupKey`, at any depth outside a `nextCall`. Any other object keeps its values.
  `references`, `language`, `app` and `workspace_status` rows keep theirs too. The `evidence`
  of an external package names a manifest, which has no language and takes none.
- Either is a default only when every such key of the page has a value for it.
- When all the page's rows are in one source set, no key and no default names it. The rows that
  keep theirs count too.
- A quiet value is never a default: a missing field says the same.

## Rows

| Rows | Change from #1640, #1672, #1690 and #1744 |
|---|---|
| `incoming_call`, incoming `producerCalls` | `path` is left out when it is what `callerLookupKey` has before its first `::`. A lookup key starts with its file's path, as the description says. |
| `producerCalls` | `inMacro` replaces the `expansion` that says the same: origin `source`, trigger `macroInvocation`. |
| `references` | no `revisionId` or `provenanceId` |
| `declaration` | no `declaration.syntaxId` beside a `stableLookupKey` |
| `source_line` | `line` and `text`. `endLine` only when it differs. The path is `meta.source.path`. |
| `handler`, and an endpoint's `handler` | no `syntaxId` beside a `stableLookupKey` |
| `endpoint_site` | no `endpoint`: it is the resolved target |
| `reference_module`, `reference_unresolved` | no `sid` beside a `path` |
| `reference_production`, `reference_test`, `observed_user` | a recovered site keeps `origin`, without `range` or `provenanceId` |
| `rule_instance`, `rule_test_only` | short evidence, below. `target` and `destination` have no `sid` beside a `path`, except where the target is one declaration of its file. `kindCounts` holds the nonzero counts. No `excepted:false` or `omittedEvidence:0`. |
| `governance` | each path's `references` is an index into `meta.rules.governance.verdicts`, which holds each distinct verdict list once |
| `configured_dependency` | layers by name, apps by ordinal |

*Amended by [#1966: `callers` also lists a function's other uses](1966-uses-in-callers.md#rows).*

A `reference_group` row keeps #1783's compact form, and the rule for missing fields doesn't
apply to it: `target:null` means unresolved sites, and `noApp`'s `target:null` that nothing
opens the group. Only its type, `view` and an external target's shared fields can be defaults.

**Evidence** of a checker row, and of its constraints, is
`{line, owner, target, relationKind, spelling, targetReason}`, with:

- `path`, and `sourceSetId` and `language` where they differ, when the evidence is in another
  file than the row's target;
- `range` instead of `line` when it has no lines, and `kind` when it has no relation kind;
- `owner` and `target` by their stable key, else their display key, else their syntax ID. So a
  readable owner always stays. Evidence without an owner keeps `callerReason`, and its
  `syntaxId` when that isn't the target's;
- freshness, and any other field it has, by the general rules.

## Metadata

- **`meta.completeness`** replaces `meta.native`:
  `{status, boundSites, unprovenSites, gapDocuments, limits}`, then, when there are any,
  `gapCandidates`, `boundElsewhereOmitted`, `pointsElsewhereOmitted` and `externalOmitted`.
  Its truncation is the section's, except that `closureCallsLeftOut` and `closureTarget` each
  mean `completeness.truncated: true` in full detail. A first row's `list` marker (#1790) is
  unchanged.
  *Amended by [#1744: the 15 older tools are removed](1744-remove-legacy-catalog.md): `externalOmitted` is gone.*
  *Amended by [#1946: unproven callers are split by what their bindings say](1946-unproven-bindings.md).*
  *Amended by [#1972: every page says how the whole list stands, and why](1972-call-list-status.md#where-it-is).*
  *Amended by [#2046: what `callers` says after an edit](2046-answers-after-an-edit.md).*
- **`gapCandidates`** keeps `path`, `line`, `cause` and `producerCall`, for at most eight
  places. `gapCandidateCount` is the number of documents with such a place, when there are more
  than are listed. By owner ruling of 2026-12-24
  (recorded on #1852) these places stay, although lists of uncovered files move to full
  detail: each spells the name, and may be a call that still needs a look.
  *Amended by [#1972: every page says how the whole list stands, and why](1972-call-list-status.md#the-reasons).*
- **`meta.root`** is `{path, lookupKey}`, and only for an endpoint's callees, whose root is the
  handler. Elsewhere it is the resolved target.
- **`meta.referenceCoverage`** is there when its `gapDocuments` isn't zero.
  `meta.referenceProvenance` is full-only.
- **`meta.references`** headers are `{status, boundSites, unprovenSites, gapDocuments, limits,
  counts}`, with `partialFileCount` and `semanticDocumentStatus` counts when they aren't zero.
  `limits` holds the codes of both `completeness.limits` and `limitationCodes`.
  *Amended by [#1957: files that use a target, and how many are missing](1957-importing-files-first.md).*
- **`meta.rules`**: `rulesFile` is its path. `check` keeps its counts, and
  `unassignedFileCount`, `partialFileCount` and `semanticDocumentStatus` when they aren't zero.
  Its `apps` and `noApp`, the same counts for each app, are full-only. Of its `limitations`,
  those with a count are the codes above, and the fixed texts are full-only.
  `governance` keeps `layerPolicy`, any denied packages and `verdicts`.
- **`meta.endpoints.query`** is `{extracted}`. **`meta.source`** is `{path, totalLines}`.
  When `paths` left the file out, `noFileSelected` says that it wasn't read
  ([#1863](1863-explore-empty-paths.md#compact-answers)).
  **`meta.metrics.partialFileCount`** is there when it isn't zero.
  *Amended by [#1941: `meta.workspace` has no limits](1941-workspace-overview.md).*
- **`data.omitted`** lists the sections that weren't asked for in one entry,
  `{reason:"not_requested", aspects:[…]}`, after the others.
  *Proposed amendment [#2183: a large folder answers with `declaration` unless aspects are named](2183-large-folders.md).*
  *Amended by [#2172: `references` of a symbol answers with its `callers` list](2172-references-of-a-symbol.md).*
- **`data.resolved.identity`** is left out for a symbol, file or directory, which its
  `lookupKey` names. A file that isn't indexed keeps it: its `indexed:false` says that the path
  names no file of the snapshot. A governance row says so too, but not every page has one.

## Calls inside a macro

A call written inside a macro invocation's arguments has `inMacro: true`: it may expand to
nothing, to several calls, or only in some builds. Any other call has no such field. It is on:

- the native rows of `trellis_incoming_calls` and `trellis_outgoing_calls`, and Explore's
  `callers` and `callees`, in both detail modes. The source is the same measured macro
  expansion that lets Trellis list the call;
- a producer call whose `expansion` has origin `source` and trigger `macroInvocation`;
- a call graph edge, when every one of its call sites is in a macro. An edge with sites of both
  kinds has no marker. A callers list shows each site.

## Calls inside a closure

#1855 marks an outgoing call that runs in a closure with `inClosure: true`. A callers list does
the same for a caller that is a closure: the native rows of `trellis_incoming_calls` and
Explore's `callers`, in both detail modes, and producer calls in both directions. Any other call
has no such field.

A compact `callerLookupKey` is then the key of the closure's nearest named function (#1855), so
it can be asked about, and so is a producer call's in full detail. `callerRole` stays the
closure's. When no named function holds the closure, the key is as before: a compact row has the
closure's syntax ID, and a full producer call has null. A full native row keeps the closure's
`ownerSyntaxId` and `callerDisplayKey`.

The marker says where the call is written, not who runs the closure.

## The text-mode page

`trellis mcp --text-results` (#1825) tells the daemon its mode when it attaches, as
`textResults: true`. A missing value or `false` means the default mode, and anything but a
boolean fails the attach. In that mode a compact Explore answer stops taking rows and name
hints when its text would pass **9,728 bytes**, whatever its sections, `source` and candidate
pages included. It always takes one row, so a page is over 10,240 bytes only when one row or
the metadata alone is larger. A cut is disclosed as any byte cut: `truncated`,
`truncationReason:"response_bytes"`, `nextOffset` and the `over_budget` omission.

So #1825's rule that the same call pages the same way in both modes no longer holds for
compact Explore answers. It still does for `detail:"full"`, for every other tool, and for the
default mode, whose page targets and frames are unchanged.

*Amended by [#2104: a single exact match also lists its first callers](2104-callers-in-search.md).*

## Catalog

- The description of `trellis_explore` says that a lookup key starts with its file's path, and
  what a missing field means. Its budgets are unchanged.
- In Explore's full output schema, the envelope no longer requires the fields that a compact
  answer can leave out. A declaration's callers and callees carry either `completeness`, or
  `referenceCoverage` and `referenceProvenance`. `ReferenceItem` doesn't require
  `revisionId`, `provenanceId`, `projection` or `ownerSyntaxId` there.
- `inMacro` is in the row and edge schemas of the three call tools, and `inClosure` in the rows
  of `trellis_incoming_calls` and in producer calls.
