# Amendment (#1700): call lists page with offset, and compact call rows are slim

- **Issue:** [#1700](https://github.com/SquashMerge/trellis/issues/1700)
- **Owner ruling:** The 2026-12-14 agent benchmark found three gaps in `trellis_incoming_calls`, and [#1700](https://github.com/SquashMerge/trellis/issues/1700) was filed to close them. The supervisor approved this design on 2026-12-14, including the final-page rule below.
- **Date:** 2026-12-14
- **Ratification:** proposed, for ratification under the supervisor's delegation
- **Amends:** [`trellis_outgoing_calls` (W4)](../../mcp-readonly-pilot-contract.md#trellis_outgoing_calls-w4), [Incoming calls (syntax tier)](../../mcp-readonly-pilot-contract.md#incoming-calls-syntax-tier), [#1674 the summary](1674-answer-completeness.md#the-summary), [#1672 compact rows](1672-slim-compact-rows.md#compact-rows)

`toolVersion` is **68** (previously 67, [#1703](1703-path-mod-attribution.md)). Both tools'
input and output schemas change. Their descriptions are unchanged. The tool sets, their
entries and their order are unchanged.

The 2026-12-14 benchmark found three gaps in `trellis_incoming_calls`:

- **No way past 50 callers.** `limit` stops at 50 and there was no cursor. A symbol with
  233 callers could not be listed, so the agent used grep instead.
- **A wrong note.** At `limit:50`, the completeness note still said "raise `limit`".
- **Large compact rows.** Each compact caller row was about 640 bytes, while #1672 had
  already cut Explore's caller rows to about 200 bytes.

## Paging

- **Input.** `trellis_incoming_calls` and `trellis_outgoing_calls` accept
  `offset?:UInt`, which defaults to 0.
  - A value that is not a safe non-negative integer fails `invalid_request`.
  - An offset past the end of the relation fails `range_too_large`, as architecture
    paging does.
  - The offset just past the last call returns an empty last page.
- **Pages.** A page holds the relation's calls `offset .. offset+limit`, in the order
  each tool already uses:
  - **Incoming:** production before test, then proximity, path, start, end and call ID.
    `offset` counts the callers *kept* after the #724 and #1638 exclusions.
  - **Outgoing:** path, start, end and call ID. `offset` counts the calls left after
    `includeExternal:false` removes external calls.
  - The order is total, so pages read at one basis neither repeat nor skip a call.
  - The response-byte fit still applies to each page.
  - The #724 and #1638 omitted counts cover the callers scanned up to the end of the
    page.
- **`data.page`.** Both tools add a required `data.page:{offset:UInt,
  nextOffset:UInt|null, nextCall?:{tool,arguments}}`.
  - `nextOffset` is `offset` plus the number of calls listed, whenever `limit` or the
    response bytes cut the page. On the last page it is null.
  - On a cut page, `nextCall` repeats the request's own arguments, with `offset` set to
    `nextOffset` and `expectedBasis` set to the answer's basis. As with #769's
    `nextCall`, it is never compacted: its `arguments` are complete and work as given.
  - `nextCall` is given only when it can be sent. Its `tools/call` frame, measured with
    a 16-digit ID and the modern protocol's per-request `_meta`, must fit the
    16,384-byte request cap. A request near the cap, for example one with a very long
    `lookupKey`, can get a page whose continuation would not fit. That page leaves
    `nextCall` out and keeps `nextOffset`. The continuation is then the same request with
    `offset:nextOffset` and `expectedBasis` set to the answer's basis, naming the
    declaration by the answer's `symbolId` in place of the long `lookupKey`.
  - There is no total, because the incoming scan stops at the first kept caller past the
    page.
  - *Amended by [#1740: a call list's `page` repeats its completeness](1740-page-completeness.md).*
- **Agreement.** `completeness.truncated` is true exactly when `page.nextOffset` is not
  null. The envelope's `truncated` and `truncationReason` keep their meanings, including
  the outgoing callee-text clip.
*Amended by [#1690: `offset` and `limit` count native calls and then producer references, one stream](1690-producer-calls-and-paging.md#standalone-call-lists).*

This replaces the incoming rule "no ... cursor in this schema". It also replaces the
inputs' "exactly" field lists, adding `offset`.

## Completeness of a page

This extends #1674's summary.

- **The note.**
  - A page cut by a `limit` below 50 says "more sites past the limit: raise `limit` or
    page with offset N".
  - A page cut at `limit:50`, or by the response bytes, says "more sites: page with
    offset N".
  - The note never says to raise `limit` when `limit` is already the maximum.
- **Counts.** `boundSites` and `unprovenSites` count the page's own calls, as #1674's
  standalone answer does, with one exception: a **last page** (`nextOffset` null) at an
  `offset` past 0 that was **read at an `expectedBasis`**.
  - Such a page counts the whole relation. The final request recounts, in the same scan
    and at the pinned basis, the sites before `offset` by #1674's rules, and adds its
    own.
  - The pin fixes the index state that is counted. It does not prove that the earlier
    pages were fetched, and a direct request for the last page counts the same way. A
    request whose `expectedBasis` is no longer current fails `revision_conflict`, as
    before.
  - Following `nextCall` gives this pin for free.
- **`status`.** `status` is `complete` exactly when all of these hold:
  - `truncated` is false;
  - `unprovenSites` is 0;
  - `gapDocuments` is 0;
  - the counts cover the whole relation, which means the page starts at offset 0 or is a
    pinned last page as above.
- **Unpinned pages.** A page at an `offset` past 0 that does not count the whole relation
  is `partial`. Its note says "the sites before offset N are on earlier pages". On the
  last page it adds "pass expectedBasis to prove the whole set".
- **Unchanged.** `gapDocuments` and `gaps` already cover the whole searched scope (or
  the owner's body) on every page.
- **Explore and graphs.** Explore sections and call graphs are unchanged.
  *Amended by [#1744: Explore's pinned last page](1744-explore-parity.md#callers-and-callees).*
  *Amended by [#1972: every page says how the whole list stands, and why](1972-call-list-status.md#every-page-counts-the-whole-list).*
*Amended by [#1690: a page past the native calls recounts them when pinned, and `segment:"producer"` is partial](1690-producer-calls-and-paging.md#standalone-call-lists).*

*Amended by [#1795: a `textual` status for incoming calls](1795-textual-completeness.md).*

## Compact rows

With `compact:true`, each `callers` and `calls` item is the compact Explore row of
[#1672](1672-slim-compact-rows.md#compact-rows) for `incoming_call` and `outgoing_call`,
built by the same code.

- **What a row keeps:**
  - `path` and `line` of the call site;
  - `calleeText`, and its clipping flag where present;
  - `disposition`, `boundaryReason`, `evidenceTier` and the effective `freshness`;
  - for incoming rows, also `callerLookupKey` (the caller's stable key, else its syntax
    ID), `callerRole` and `bindingMatch`;
  - a located target as `{kind:"internal",syntaxId,path}` or the external declared
    target. A target that is the answer's own `symbolId` is left out.
- **Defaults.** Values the rows share go once in `data.defaults`, by #1672's section
  rule:
  - incoming: `callerRole`, `calleeText`, `disposition`, `boundaryReason`,
    `evidenceTier` and `freshness`;
  - outgoing: `path`, `boundaryReason`, `evidenceTier` and `freshness`;
  - both: the rows' and targets' `sourceSetId` and `language`.

  A row that leaves out a listed field has the default value. A field defaults only when
  every row carries it.
- **Documents.** Compact data leaves out `documents`, because each row names its path.
- **Unchanged.** Compact rows still carry no name hints and no site labels (#944).
  Everything else that #528, #944 and #1674 keep in compact data stays.

`compact:false` answers are unchanged, apart from the new `data.page`. On an index of
this repository, a `limit:50` compact page of `src/mcp/tools.rs::failure`'s callers went
from 608 to 137 bytes per row (37,093 to 9,535 bytes per response), the same rows as the
Explore callers section.

## Catalog

- **Input schemas.** Both tools add `offset` after `limit`.
- **Output schemas.**
  - Both add the required `data.page` and the optional `data.defaults`.
  - Each item is now `anyOf` of the full item and the new compact definition
    (`CompactIncomingCaller` or `CompactCallItem`, with `CompactTarget`).
  - `documents` is no longer required.
- **Discovery.** Code-mode discovery of the default catalog grows by about 130 bytes,
  for the two new `offset` lines. It stays within its pin.
