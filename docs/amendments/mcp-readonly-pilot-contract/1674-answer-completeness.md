# Amendment (#1674): completeness per answer, not per document

- **Issue:** [#1674](https://github.com/SquashMerge/trellis/issues/1674)
- **Owner ruling:** the owner approved [#1674](https://github.com/SquashMerge/trellis/issues/1674) on 2026-12-13: report completeness per answer, scoped to the sites the answer covers, and keep document-level `partial` and `coverageIncomplete` only where a gap affects those sites
- **Date:** 2026-12-13
- **Ratification:** Ratified by the supervisor on 2026-12-13 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner-approved #1674 (2026-12-13) with the supervisor-approved design (answer-scoped completeness from native unmeasured regions; semantic partial excluded; call_graph MCP-level only, GraphResult unchanged; references deferred to #1688), as confirmed in Prime's source reviews.
- **Amends:** [Incoming calls (syntax tier)](../../mcp-readonly-pilot-contract.md#incoming-calls-syntax-tier), [`trellis_find_symbols` (W2)](../../mcp-readonly-pilot-contract.md#trellis_find_symbols-w2), [`trellis_call_graph` (#40)](../../mcp-readonly-pilot-contract.md#trellis_call_graph-40), [Result completeness, bounds and failure precedence](../../mcp-readonly-pilot-contract.md#result-completeness-bounds-and-failure-precedence), [#1584 metadata](1584-explore.md#exact-metadata-and-closure), [#1637 What `partial` means](1637-site-coverage.md#what-partial-means)

`toolVersion` is **66** (previously 65, #1672 by #1689).

In the 2026-12-13 benchmark, 693 of this repository's 740 Rust documents had a `partial`
native tuple, nearly all because of opaque macro or attribute token trees, and 667 had a
`partial` semantic tuple (#1637). Every callers and references answer therefore carried
`partial:true` and `coverageIncomplete`, even when every name-matched site was bound, and
agents re-checked the answers with grep. This amendment scopes those labels to what could
change the answer.

## What could hide a site

A call list's sites are measured native calls. A true site is missing from an answer only
when:

- it lies in **unmeasured source** of a selected `partial` or `failed` native tuple in the
  searched scope;
- the answer was cut (limit, page, response bytes or graph bounds); or
- it is outside the name and call model: aliases, function values, re-exports, dynamic
  dispatch, implicit calls (operators, `Drop`, `Deref`) and procedural macro output. These
  are the answer's `limits`.

A listed site is wrong only when its binding is unproven. A `partial` semantic tuple never
hides a native site: its opaque skips are the same native gaps, a capped or invalid-range
document publishes no claims, so its calls are unbound, and an omitted dependent fact leaves
that call unbound. Unbound sites are counted as unproven, so the semantic tuple's state adds
nothing and no longer raises `partial` or `coverageIncomplete`. Unselected tuples stay
outside the searched scope, as before.

## Unmeasured source

From the admitted snapshot only, for a selected tuple:

- `complete`: none.
- `partial` whose diagnostic is exactly the opaque-token-tree diagnostic (`opaque Rust
  macro/attribute token trees skipped; calls and definitions inside were not measured`):
  its recorded gap ranges.
- any other `partial` (parser recovery, walk bounds, a kept file module) and `failed`: the
  whole document, since those can leave unrecorded source unmeasured.
- a source capture admitted without its text (oversized, not UTF-8, or not a regular file,
  #576): the whole document, and it matches every probe at line 1. The stored placeholder is
  not the file, which could hold anything.

*Amended by [#1684: subtract proved regions only from the separate reference inventory](1684-producer-references-in-native-gaps.md#reference-coverage).*

The reader takes the documents and the kept documents' recorded gaps in two grouped reads
per call. Then, one document at a time, it reads only that document's region bytes from the
captured source in the index, probes them and drops them, so at most one document's source
is held. There is no re-measurement and no index change: the extractor's sources, which are
hashed into its producer identity, are unchanged. The deadline is checked every 1,024 grouped
rows and before each document, so a slow scope fails `deadline_exceeded` (retryable), never
a partial answer.

## Probes

Whether unmeasured source could hold a site is conservative:

- **A call of a name** (incoming calls, caller graphs): the region holds the declaration's
  decoded name with no ASCII identifier byte (`[A-Za-z0-9_]`) on either side. A non-ASCII
  byte never blocks a match, since it may be a separator such as U+00A0. Other spellings
  under the language's name comparison also match, each rule wherever it applies:
  - any non-ASCII byte, for a non-ASCII name in any language;
  - any non-ASCII byte in Python, whose NFKC folding maps many characters to ASCII;
  - a backslash in Java, JavaScript and TypeScript (`\u` escapes);
  - in Rust (NFC), the Kelvin sign U+212A for a name with a `K`, the one identifier
    character whose NFC form is ASCII.

  *Amended by [#2080: which backslashes can spell a name](2080-escaped-names.md).*
- **A call inside a declaration** (outgoing calls, callee graphs): an opaque Rust region
  that overlaps the declaration and holds a `(`, since a Rust call always has one. Any other
  unmeasured region that overlaps it matches.
  *Amended by [#1738: call probes skip literals and comments in opaque Rust regions](1738-probes-skip-literals.md).*
- **A declaration name** (find): the region holds the query, ignoring ASCII case, with the
  same other-spelling rule. W2 also matches literal substrings of syntax IDs, which a
  declaration hidden in unmeasured source would have but no source spells. So a query that
  could occur in a syntax ID (a substring of `sid:v1:`, or a suffix of it followed by 1-32 hex
  digits) counts every unmeasured region in the searched scope.

*Amended by [#1684: apply name and owner probes separately for references](1684-producer-references-in-native-gaps.md#reference-coverage).*

## The summary

`trellis_incoming_calls`, `trellis_outgoing_calls` and `trellis_call_graph` add a required
`data.completeness`. Explore's `callers` and `callees` sections add it to
`meta.native.incoming` and `meta.native.outgoing`, in both detail modes. It is closed, the
same in compact and full answers, and a few hundred bytes:

```
completeness:{status:"complete"|"partial", truncated:boolean, boundSites:UInt,
  unprovenSites:UInt, gapDocuments:UInt, gaps:[{path:Path,line:UInt}] (at most 3),
  limits:[code], note:Text}
```

*Amended by [#1740: a call list's `page` repeats its completeness](1740-page-completeness.md).*
*Amended by [#1946: unproven callers are split by what their bindings say](1946-unproven-bindings.md).*
*Amended by [#2046: what `callers` says after an edit](2046-answers-after-an-edit.md).*

- **`status`** is `complete` exactly when `truncated` is false, `unprovenSites` is 0 and
  `gapDocuments` is 0. It means the answer is the whole relation and every site in it is
  proven.
  *Amended by [#1856: an Explore relation that `paths` leave no file to search isn't `complete`](1856-references-no-file.md#explore).*
  *Amended by [#1972: every page says how the whole list stands, and why](1972-call-list-status.md#the-three-words).*
- **`truncated`**: the answer holds less than the relation. The `note` says how to get the
  rest: raise `limit`, ask with `compact:true` (response bytes), page an Explore section from
  its `nextOffset`, or see a graph's `frontier`.
  *Amended by [#1700: completeness of a page](1700-call-list-paging.md#completeness-of-a-page): call lists page with `offset`, and a pinned last page counts the whole relation.*
  *Amended by [#1744: so does a pinned last Explore page](1744-explore-parity.md#callers-and-callees).*
  *Amended by [#1690: a call list's `truncated` also covers its producer references](1690-producer-calls-and-paging.md#standalone-call-lists).*
- **Incoming calls.** `boundSites` counts the listed `boundHere` callers. `unprovenSites`
  counts the listed `pointsHere` and `noTarget` callers, plus the `pointsElsewhere` callers,
  listed or left out by #1638, whose binding does not prove another target: a dispatch or
  ambiguous boundary, or evidence that is not fresh, which could still reach this
  declaration. A fresh direct or external binding elsewhere, and the #724 exclusion, prove
  the caller is not a site. The #1638 scan counts those callers in the same window as
  `pointsElsewhereOmitted`. `gapDocuments` counts the searched scope's documents whose
  unmeasured source could hold a call spelled with the declaration's name, whatever the page
  emits (Explore's source filter applies).
  *Amended by [#1982: an external name that may be the checkout's own](1982-external-may-be-ours.md).*
- **Outgoing calls.** `boundSites` counts the listed calls with a fresh binding to a direct,
  external or dispatch target (a dispatch call names its trait method; which impl runs is the
  `dynamicDispatch` limit). Every other listed call is unproven. `gapDocuments` is 1 when the
  owner's unmeasured source could hold a call. An external call left out by
  `includeExternal:false` (#665, counted in `externalOmitted`) counts in neither when its
  fresh binding proves the external target (boundary `none` or `external`). Otherwise
  (stale, possibly stale, or another boundary) it counts in `unprovenSites`, so leaving it
  out never makes an answer `complete`. A clipped `calleeText` still sets the envelope's
  `truncated` and `partial`, but cuts no site.
  *Amended by [#1855: a closure's calls count with its function's](1855-graph-through-closures.md).*
- **Call graphs.** `boundSites` sums the call sites of the edges the graph traversed or ended
  at an external target. `unprovenSites` sums the edges cut by missing, unresolved,
  ambiguous, dispatch, stale or pending evidence, plus `omitted.evidence`. `gapDocuments`
  counts the documents whose unmeasured source could hold a site of a node the graph
  expanded: every returned node but those cut at the requested depth. Callee mode probes each
  node's own range. Caller mode probes the node's searched scope for its name, within the
  `app` filter's files when there is one, since the graph admits only those callers. `truncated` is
  set by the graph's bounds as its envelope reports them (depth, nodes, calls, response
  bytes), and by filtered sites. A depth cut makes the answer `partial` only through
  `truncated`, and its `frontier` says where to continue.
  *Amended by [#1855: a graph that stopped at a closure is never `complete`](1855-graph-through-closures.md).*
- **`limits`** are fixed per relation. Callers: `aliases`, `functionValues`, `reExports`,
  `dynamicDispatch`, `implicitCalls`, `procMacros`. Callees: `dynamicDispatch`,
  `implicitCalls`, `procMacros`. The note ends with one fixed sentence that names them.
  `match.limitations` on incoming calls is unchanged. Opaque macros are no longer a blind
  limit: their token trees are probed.
  *Amended by [#1855: callee `limits` gain `functionValues`](1855-graph-through-closures.md#call-lists-and-explore).*
  *Amended by [#1790: the note no longer ends with the limits sentence, and a list's first row carries its status](1790-list-status-on-first-row.md#notes).*

*Amended by [#1795: a `textual` status for incoming calls](1795-textual-completeness.md).*

*Amended by [#1684: report reference coverage apart from native call completeness](1684-producer-references-in-native-gaps.md#reference-coverage).*
*Amended by [#1852: compact Explore keeps the status, counts and limits as `meta.completeness`](1852-short-compact-answers.md#metadata).*
*Amended by [#1701: call graphs answer what they built by the deadline, and name what is unproven](1701-call-graph-partial-on-deadline.md).*

## Labels

- **Incoming and outgoing calls**, including Explore's sections: `partial` is `status ==
  "partial"`, or, for outgoing calls, a clipped `calleeText`. This replaces the previous
  causes: any selected `partial` or `failed` native tuple in the searched scope, an emitted
  call's partial semantic tuple, and pending semantic documents (their calls are unbound, so
  they count as unproven). `coverageIncomplete` is present exactly when `gapDocuments > 0`,
  with null provenance, before the other warnings-v1 codes. Its message gives the count and
  the first `path:line`.
  *Amended by [#1972: every page says how the whole list stands, and why](1972-call-list-status.md#where-it-is).*
- **Call graph:** the MCP envelope's `partial` is `status == "partial"` or a historical
  semantic overlay (`semanticProjections`). Its `warnings` are the result's, with
  `coverageIncomplete` replaced by the scoped warning above. `data.result` keeps the
  contract-v1 `GraphResult` unchanged, its own `partial` and warnings included, and so does
  the browser. This changes the #40 rule that the envelope's `warnings` and `partial` repeat
  the result's.
- **Find** (`trellis_find_symbols` by query): `partial` and the aggregate
  `coverageIncomplete` come from the searched documents whose unmeasured source could hold a
  matching name, not from every selected `partial` or `failed` tuple. Truncation still sets
  `partial`. Find by `lookupKey`, lookup alternatives and `trellis_search_symbols` keep the
  whole-scope rule.
- **Declaration** (`trellis_declaration`, and Explore declaration rows): the record is
  measured from the declaration's own syntax, and a recorded opaque token tree removes none of
  its facts. So `partial` and `coverageIncomplete` come only from the declaration's own
  document when its tuple is `failed` or `partial` for another reason. A declaration listing
  (Explore file, directory and members sections) keeps its searched scope's coverage.
- **Unchanged:** every `scopeCoverage` row and its #1637 `sites`, describe, the full-mode
  `coverage` tables, architecture answers (`trellis_references`, rules and endpoints, which
  stay `partial:true` by their own contract), and every bound and budget.
  *Amended by [#1688: file-level references report their own completeness](1688-reference-completeness.md).*

*Amended by [#1795: a `textual` status for incoming calls](1795-textual-completeness.md).*

*Amended by [#1687: a graph answer's `partial` and `coverageIncomplete` follow its own sites](../contract-v1/1687-graph-partial-scope.md).*
*Amended by [#1744: `trellis_search`, and the `preview` tool set](1744-trellis-search.md): its `name` answers carry find's completeness as `data.completeness`.*

## What `partial` means, now

The #1637 section says a `partial` tuple's envelope `partial:true` and `coverageIncomplete`
are unchanged. For the answers above, a tuple's state now reaches the labels only through
the unmeasured source it could hide a site in.

## Catalog

Only the three tools' full output schemas change (`--full-output-schemas`). Each adds the
closed `Completeness` definition and the required `data.completeness`, which refers to it
and carries its explanation as the property's `description`. The tool descriptions and the
default advertised envelopes, which name only top-level envelope fields (#1673), are
unchanged, so code-mode discovery stays the same size. Explore's sections are open objects,
so its schema is unchanged too.
