# Design note: completeness that survives projection (#1790)

**Status:** Proposed, revised after Prime's design review of the first draft (HOLD at
`e66c3d91`). The contract text is the proposed
[amendment](../amendments/mcp-readonly-pilot-contract/1790-list-status-on-first-row.md), for
owner ratification: it removes #1740's `page.completeness` and changes the text of the
completeness `note`. [Owner questions](#7-owner-questions) lists what needs a ruling. No code
changes until the design clears review.

**What changed after the review:**

- The marker no longer carries a cursor. `page.nextOffset` stays the one continuation (§3.1).
- A call marker names its scope, native calls, and never sits on a producer-reference
  row (§3.2).
- §4 proves the Explore ceiling for every call, not from sample medians, and §4.2 says how
  the fitters charge the marker.
- The call graph's note is in scope (§3.4).
- The catalog numbers are Prime's measurements.

## Problem

Calls and references answers carry a completeness summary (#1674, #1688). #1740 (PR #1761)
copied its status and counts into `page`, because code-mode agents keep `page` to continue.
The 2026-12-19 benchmark (72 trials, two Trellis arms) found that agents still lose it:
they project results in code, keeping a row array or a section's rows and dropping wrapper
fields. The benchmark's largest follow-up bucket, about 3.3M tokens of grep and read in 292
calls, came after answers whose completeness the agent never saw.

The issue also notes that Explore carries completeness in about three places, and that raw
Explore tokens per trial rose from about 55.7k to 70.0k.

This note:

1. lists every place completeness and paging state appear today;
2. works out from the benchmark what agents actually project;
3. proposes one compact status, carried where those projections keep it, with the
   duplicates removed;
4. measures the byte cost against Explore's pre-#1740 payload, on the same retained rows,
   and the catalog budgets;
5. names the contract changes, tests and `toolVersion`.

The benchmark analysis is private. This note uses aggregate counts only.

**The payload acceptance, as clarified (2026-12-20).** #1790's acceptance says "Explore's
per-call payload is no larger than before #1740". The supervisor wrote that line, and on
2026-12-20 clarified what it means: completeness overhead must not grow. Pages are not
required to hold fewer rows. The comparison is a **fixed retained payload**: for the same
retained rows and hints, every response is no larger than its pre-#1740 shape. A page that
fits more rows or hints under the unchanged caps (the 24,576-byte architecture page target
and the 49,152-byte full-detail frame) is a benefit. Total bytes per call stay bounded by
those caps, as they are today.

## 1. Inventory

### 1.1 Standalone call lists

`trellis_incoming_calls` and `trellis_outgoing_calls` work the same way in compact and full
detail.

| What | Where | Source |
|---|---|---|
| Summary | `data.completeness`: `status`, `truncated`, `boundSites`, `unprovenSites`, `gapDocuments`, `gaps` (at most 3), `limits` and `note` | #1674 [the summary](../amendments/mcp-readonly-pilot-contract/1674-answer-completeness.md#the-summary); `Sites::value` in `src/mcp/projection/completeness.rs` |
| Compact copy | `data.page.completeness`: `status`, `truncated`, `boundSites`, `unprovenSites` and `gapDocuments` | #1740 [the mirror](../amendments/mcp-readonly-pilot-contract/1740-page-completeness.md#the-mirror); `page_summary` and `PAGE_FIELDS`, called from `project_outgoing` and `project_incoming` in `src/mcp/projection.rs` |
| Labels | envelope `partial` (`status == "partial"`, or a clipped `calleeText`); `coverageIncomplete` when `gapDocuments > 0`; `truncated` and `truncationReason` | #1674 [labels](../amendments/mcp-readonly-pilot-contract/1674-answer-completeness.md#labels) |
| Producer references | `data.referenceCoverage:{gapDocuments}`; rows in `data.references.items` | #1684, #1690; `reference_coverage` |
| Paging | `data.page:{offset, nextOffset, nextCall?}`, with no total | #1700 [paging](../amendments/mcp-readonly-pilot-contract/1700-call-list-paging.md#paging) |

In the full output schemas (`src/mcp/catalog.rs`, `CATALOG`), `data.page` is closed and
requires `completeness`. That copy is a 327-byte closed object.

### 1.2 Call graph

`trellis_call_graph` carries `data.completeness`, which adds #1701's `unproven`,
`unexpanded` and `unexpandedNodes`. Its `data.result` keeps `partial`, `truncated`,
`frontier` and `omitted`. The envelope carries `partial` and the scoped
`coverageIncomplete`. There is no `page`. #1740 left the graph unchanged. This design gives it
no marker. Its only change is the shorter `note` (§3.3), because the graph's summary is built
by the same `Sites::value` as the call lists' (§3.4).

### 1.3 `trellis_references`

| What | Where | Source |
|---|---|---|
| Summary | `data.completeness`: as for calls, plus `gaps[].cause` and `gapCauses`; `truncated` is always false | #1688 [the summary](../amendments/mcp-readonly-pilot-contract/1688-reference-completeness.md#the-summary); `src/references/completeness.rs` |
| Compact copy | `data.page.completeness` | #1740 [references](../amendments/mcp-readonly-pilot-contract/1740-page-completeness.md#references); `paged` in `src/mcp/architecture.rs` |
| Labels | envelope `partial` and `coverageIncomplete` | #1688 [labels](../amendments/mcp-readonly-pilot-contract/1688-reference-completeness.md#labels); `src/mcp/architecture.rs` |
| Paging | `data.page:{offset, nextOffset, total}` over one ordered sequence of the paged arrays (`modules`, `production`, `tests`, `unresolved`, `externalPackages`, or `groups`) | `paged` |

### 1.4 Explore

Compact and full detail carry the same completeness fields. Detail decides only the row
DTOs and the full-only proof tables.

| Section | Summary | Compact copy | Labels | Other | Paging |
|---|---|---|---|---|---|
| `callers` and `callees` of a declaration | `meta.native.incoming` or `outgoing`, `.completeness` (#1674) | `page.completeness` (#1740) | `meta.labels`: `partial`, `truncated`, `truncationReason`, and `warnings` with `coverageIncomplete`. The envelope's `partial` and `warnings` are the union over sections | `meta.referenceCoverage:{gapDocuments}` and `referenceProvenance` for the appended producer reference rows (#1684). Full-only: `scopeCoverage` (#1637), `coverage` | section `page:{offset, nextOffset, total}`; an `over_budget` omission's `offset` and `count` |
| `callers` of an endpoint | none (structural `endpoint_site` rows) | none | structural | none | section `page` |
| `references` | `meta.references.out` and `.in`, each with `.completeness` (#1688) | none | out and in labels combined | none | one section `page` over both views |
| Observed users (a rules section) | `meta.references.users.completeness` | none | the rules section's labels | none | section `page` |

Code: `native_meta`, `reference_labels`, `append_references` and the page mirror in
`Section::project` (`src/mcp/explore/project.rs`); the reference headers and `view`-tagged
rows in `src/mcp/explore/read.rs`; and the full schema in `src/mcp/explore.rs`. That
schema closes `Page` and the reference rows (`ReferenceItem`), and leaves other sections
open. #1640 and #1672 set the compact rows and `meta.defaults`. #1584 and #1640 set the
row tags and `TaggedRow={type,row}`.

### 1.5 What the "three places" are

Measured on the run's compact Explore `callers` sections (median bytes):

| Part | Bytes |
|---|---:|
| `meta.native.incoming.completeness` | 528 |
| `page.completeness`, with its key | 105 |
| `meta.referenceCoverage` | 19 |
| `meta.labels`, with the `coverageIncomplete` warning | 254 |
| the envelope's `warnings`, repeating it | 164 |
| `scopeCoverage`, in full detail only | 2,751 |

Only `page.completeness` is a copy that #1740 added. `referenceCoverage` belongs to the
appended producer reference rows, a different relation, so it is not a copy. The warning's
count and first `path:line` repeat the summary. The warning predates #1740.

**Correction to the issue's premise.** From the 12-17 run to the 12-19 run, a compact
`callers` section grew by a median of 387 bytes, from 5,822 to 6,209:

- about 105 bytes are #1740's copy;
- the rest is the label warning (+161) and the summary's gaps and longer note (+116). Both
  appear because the answers became `partial` (#1738's target-independent gap floor), not
  because of a new copy.

The rise in raw tokens per trial, from 55.7k to 70.0k, mostly reflects which calls agents
returned raw:

- `detail:"full"` calls rose from 14 to 30, and their sections carry `scopeCoverage`;
- the raw results now include references sections, whose two headers total about 2.4 KB.

Removing #1740's copy restores the pre-#1740 shape. It will not by itself take Explore back
to 55.7k.

## 2. What agents project

This section uses the 12-19 run, both Trellis arms. The method follows the run's follow-up
analysis: tokens are output bytes × later turns × 0.30, and a follow-up belongs to the
latest Trellis answer before it.

### 2.1 The "92 of 111" splits

| Arm | Projected results | From tools that carry completeness | Completeness visible | Not visible |
|---|---:|---:|---:|---:|
| trellis | 111 | 46 (calls, references, call graph) | 19 | 27 |
| trellis-explore | 71 | 28 (a `callers`, `callees` or `references` aspect) | 4 | 24 |

The other 65 trellis-arm projections are of tools that have no answer completeness:
declaration, find, rules, describe and search. A placement change can reach at most the 51
results in the last column.

The follow-up grep and read after answers with no visible completeness, 3.34M in 292
calls, splits as follows:

| Last Trellis answer before the follow-up | Results | Follow-ups | Tokens |
|---|---:|---:|---:|
| A tool with no answer completeness | 149 | 195 | 1.99M |
| A completeness-bearing answer the projection dropped it from | 51 | 83 | 0.78M |
| A failure (deadline, range, throttling) or a raw section the extractor did not count | 15 | 14 | 0.57M |

So the bucket this issue can move is about **0.78M per run**, not 2.84M. Moving it also
depends on the status saying something decisive: in 12-19, nearly every calls and references
answer was `partial`, and 14 of the 14 trellis trials that saw a `partial` grepped anyway.
That is #1795's and #1738's problem. This design makes the status visible; those make it
worth reading.

### 2.2 Projection shapes

Each of the 74 projected completeness-bearing results falls into one or more of these
shapes. The examples are the generic forms agents wrote.

| Shape | Example | Results | Visible today |
|---|---|---:|---:|
| Keeps `page` (or all of `data`), beside rows or picks | `{callers: d.callers, page: d.page}` | 23 | 23 |
| Returns a row array whole, sliced from the head, filtered, or unwrapped | `d.callers`, `d.callers.slice(0,2)`, `s.rows`, `s.rows.map(x => x.row)` | 27 (16 of them also keep `page`) | 16 |
| Keeps one `page` scalar and picks row fields | `sections.map(s => [s.aspect, s.page.total, s.rows.map(x => [x.row.path, x.row.line])])`, or a paging loop that keeps `page.nextOffset` | 20 (Explore keeps `.total` 14 times; loops keep `.nextOffset` 9 times) | 0 |
| Picks row fields or aggregates (sets of paths, counts) only | `d.callers.map(c => [c.path, c.line])`, `new Set(rows.map(r => r.path))` | 20 | 0 |

The rows add to 90 for 74 results because 16 results keep both `page` and rows.

- **Head access beats tail access.** Across all projected code, head slices or `[0]` occur 16
  times and tail slices once. Agents peek at the first rows to learn the shape.
- **Array methods run on the rows directly.** `.map` occurs 49 times, `.filter` 25 times and
  `.length` 4 times.
- **No placement survives a field pick.** 40 of the 51 invisible results pick named fields
  or aggregate. Only a field the agent chooses to keep survives.
- **The paging marker already rides in `nextOffset`** for the loops that keep it. The greps
  that found only rows the agent had not yet fetched (about 0.84M) followed unfetched pages,
  projections that dropped rows, and other queries. A row-level cursor would reach the peeks
  among them, but §3.1 shows it cannot be scoped to the row's own list.


## 3. Proposal

### 3.1 Options weighed

The count is how many of the 74 projected completeness-bearing results would show a status.
"Harm" is what the option breaks in the observed code, or in the contract. The bytes are the
worst case for one Explore section header against its pre-#1740 size, with §3.3 applied and
every count at the 16-digit `UInt` maximum.

| Option | Shows | Harm | Worst bytes per header |
|---|---:|---|---:|
| Today: #1740's `page.completeness` | 23 | none | +105 or more (no §3.3) |
| **A′. A scoped status and gap count on the first row; the cursor stays in `page`** | **23** | none | **−9** |
| A. A′, plus a row cursor defined as the enclosing stream's continuation | 23 | a second cursor copy, and a reader can mistake it for the array's own | +21 (a reference view: 60 + 30 − 69) |
| B. A′, plus `page.status` | 30 | a second compact status copy | +11 (a callees section: −9 + 20) |
| Flag on the last row | 18 (head slices drop it) | none | as A′ |
| Sentinel last row | about 18 | `rows.length` counts it, and 4 projections count rows. Field picks yield a tuple of nulls, `x.row.*` on a row-less sentinel throws, and path sets gain `undefined` | as A′ or worse |
| Row array becomes `{items, status}` | about 15 (only where the container is returned whole) | every `.map`, `.filter` and `.slice` on the array throws (82 uses) | about +30 |
| Flag on every row | about 24 (also survives filters) | none | up to 82 per row |

- **A, A′ and B against today.** A and A′ keep the 16 projections that keep both `page` and
  rows. They gain 7 of the 11 rows-only results; the other 4 are call graphs, or a filter
  that may drop the first row. They lose the 7 projections that keep only `page`. B keeps
  those 7 as well.
- **The cursor cannot be the row's own.** One `page.nextOffset` continues the whole stream:
  - `trellis_references` pages `modules`, `externalPackages`, `production`, `tests`,
    `unresolved` (or `groups`) as one sequence in `paged`;
  - an Explore references section concatenates `out` then `in`;
  - a call section runs native calls, then producer references (#1690);
  - observed users share their rules page with other rows.

  So the last `production` edge, `out` row or native call on a page can sit under a
  non-null cursor even when its own array, view or relation is exhausted. A row cursor
  could only mean "the enclosing stream continues", a second copy of `page.nextOffset`,
  and its digits break the per-header bound for reference views. A′ leaves the cursor in
  `page`. The paging-marker request is met there, not on the row.
- **The other options.** The sentinel and the object wrapper break the projections agents
  write most often. A flag on every row breaks the payload bound. The first row beats the
  last because agents peek at heads (§2.2).

### 3.2 Recommendation: A′

One compact **list marker** goes on the first row of each list that has a completeness
summary. `page` goes back to paging only:

```
native call rows:              list:{scope:"nativeCalls", status:"complete"|"partial", gapDocuments:UInt}
reference and observed-user rows:  list:{status:"complete"|"partial", gapDocuments:UInt}
```

- **Values.** `status` and `gapDocuments` are the same fields of the summary the marker
  names, equal by construction on every page and in both detail modes.
  - `gapDocuments > 0` is the "could hide a site" signal, and `coverageIncomplete` fires on
    it.
  - #1795 will add `textual` to `status` here when it lands.
  - The marker makes no claim about rows past the page. `page.nextOffset` is the only
    cursor.
- **Scope.**
  - **A call marker carries `scope:"nativeCalls"`.** Its status is the native call
    relation's (#1674). In an Explore call section, native call rows share the array with
    producer-reference rows (#1684, #1690), whose coverage that status does not describe.
    `rows.map(x => x.row)` drops the tag, so the scope must travel in the field itself.
    The value says "native" because #1690's producer references can be calls too.
  - **A producer-reference row never carries a marker.** `referenceCoverage` gives a gap
    count, not a status, so there is nothing scoped to put there. A page with no native
    call row carries no call marker, which covers two cases:
    - an Explore page that starts in the producer segment;
    - a standalone `segment:"producer"` page, whose native status is necessarily
      `partial`.
  - **A reference or observed-user marker carries no `scope`.** The scope is already on the
    row:
    - an Explore reference row names its `view` (`out` or `in`) in the same object;
    - observed-user rows and the rows of `trellis_references` each belong to one relation.

    A `scope` there would duplicate `view` and break the per-header bound (§4.1).
- **Where:**
  - call lists: `callers[0]` or `calls[0]`, never `references.items`;
  - `trellis_references`: the first row of each non-empty paged array (`modules`,
    `production`, `tests`, `unresolved`, `externalPackages`, or `groups`), from
    `data.completeness`, because agents project a single array;
  - Explore `callers` and `callees` with a summary: the first `incoming_call` or
    `outgoing_call` row of the page, inside `row` (`rows[k].row.list`) so that
    `rows.map(x => x.row)` keeps it;
  - Explore `references`: the first row of each `view` on the page, from
    `meta.references.<view>.completeness`;
  - observed users: the first `observed_user` row of the page, from the `users` header.
- **Nowhere else.** No other row carries it, and `meta.defaults` never holds it. An empty
  array, or an array with no row of the marked relation, carries none. An agent that
  projects only such rows sees what it sees today. The summary, labels and `page` still
  answer.
- **One canonical summary.** The full summary stays where it is: `data.completeness`, or the
  Explore header. The marker is the one compact copy, and `page.completeness` is removed
  everywhere.

**Why A′.**

- It meets the acceptance: a rows-only or section-items-only projection shows the status.
- It keeps one compact placement.
- It is the only option whose Explore ceiling holds for every call (§4.1).
- On this run it shows the status as often as today: 23 of 74. It does not raise aggregate
  visibility. The gain is that what it shows is scoped and lands where the acceptance
  projections look.
- B shows more (30), but it needs a second copy and another removal to meet the pointwise
  bound.

The numbers come from one run and are small, so the choice is
[owner question 1](#7-owner-questions).

### 3.3 Paying for the marker: drop the note's fixed sentence

The completeness `note` ends with a fixed sentence that only restates `limits`. Dropping it
replaces `". " + sentence` with `"."`:

| Relation | Sentence | Bytes saved |
|---|---|---:|
| callers | "Not seen by a name match: aliases, function values, re-exports, dynamic dispatch, implicit calls, procedural macros." | 117 |
| callees | "Not seen: dynamic dispatch targets, implicit calls, procedural macro output." | 77 |
| references | "Structural conventions are not compiler resolution; see limitations." | 69 |

The sentence goes from every note:

- the call lists, the call graph and `trellis_references`;
- Explore's native and reference headers;
- both detail modes.

The call graph's note shares this code (`Sites::value`), and one rule is simpler than an
exception.

`limits` keeps the codes, following #1672's precedent of compact codes over prose. The grep
follow-up analysis also found the callers sentence misleading. "Not seen by a name match"
implies that a name match ran and found nothing, but the answer never says what it found.

### 3.4 Unchanged

- **The call graph gets no marker.** Its `nodes[0]` is the root, which the common
  projections drop (`nodes.slice(1)`, `nodes.filter(n => n.depth)`). Of the 15 graph
  projections with no visible completeness, 12 pick fields or aggregate. Its only change is
  the shorter note (§3.3). `data.result.partial`, `truncated` and `frontier` stay as #1740
  left them.
- **Every summary field other than the note text**, and where each summary sits.
- **Labels and warnings**, including `coverageIncomplete`.
- **`referenceCoverage`.**
- **Paging order and semantics.**
- **Bounds.**
- **Tool descriptions and the advertised envelopes**, so code-mode discovery is unchanged.

A description line telling agents to keep `page` was considered and rejected. Explore's
discovery pin has 42 bytes of headroom, and the 12-19 run shows agents saw `page`'s
completeness in raw output and still picked `.total`.

## 4. Budgets

### 4.1 Explore per-call payload: a bound for every retained payload

**Marker sizes**, as exact compact JSON including the leading comma and key. `d(n)` is the
number of decimal digits of `n`. The `UInt` maximum, 2⁵³ − 1, has 16.

| Marker | `complete` (then `gapDocuments` is 0) | `partial` | Maximum |
|---|---:|---:|---:|
| Native calls: `,"list":{"scope":"nativeCalls","status":…,"gapDocuments":n}` | 68 | 66 + d(n) | 82 |
| Native calls, outgoing (#1674: `gapDocuments` is 0 or 1) | 68 | 67 | 68 |
| Reference or observed user: `,"list":{"status":…,"gapDocuments":n}` | 46 | 44 + d(n) | 60 |

**The bound.** It uses the fixed-retained-payload comparison from the 2026-12-20
clarification. Take one Explore response. Compare it with the response that keeps exactly
the same retained rows, hints and sections in the pre-#1740 shape (today, without
`page.completeness`). Every byte that differs belongs to a completeness header
(`meta.native.<dir>`, `meta.references.out`, `in` or `users`) or to that header's marker:

- each header loses its note's fixed sentence (§3.3);
- each header has at most one marker on the page;
- nothing else in the response changes: the retained rows and hints, other sections,
  `data.page`, labels and the envelope.

| Header | Sentence saved | Largest marker | Worst change |
|---|---:|---:|---:|
| Native callers (`meta.native.incoming`) | 117 | 82 | −35 |
| Native callees (`meta.native.outgoing`) | 77 | 68 | −9 |
| `meta.references.out` or `.in` | 69 | 60 | −9 |
| `meta.references.users` | 69 | 60 | −9 |
| A header with no marked row on the page | full saving | 0 | −69 or less |

So **every Explore response that carries completeness is at least 9 bytes smaller than
the pre-#1740 shape of the same retained payload, whatever its counts**. A response without
completeness is unchanged. This holds in both detail modes.

**What this does not claim.** The fitters are greedy (§4.2). Once a header's overhead
shrinks, the same request can fit another row or callee hint under the same cap. Its
response can then be larger than the pre-#1740 response to that request, because it carries
more retained payload. That is the intended outcome. The page caps, which are unchanged,
bound each call's total bytes.

**Against today**, each callers or callees section also drops `page.completeness`, which is
at least 101 bytes. A section with the same rows therefore never costs more than today, so
no Explore page or call-list page holds fewer rows than it does today. It may hold more.

The same changes, applied to the run's real outputs with their retained rows held fixed,
give these deltas against the pre-#1740 shape (compact JSON):

| Results | n | Median | Least saving | Against today, median |
|---|---:|---:|---:|---:|
| Explore, compact | 22 | −55 | −15 | −161 |
| Explore, full | 1 | −55 | −55 | −160 |
| `trellis_incoming_calls` | 6 | −55 | −55 | −160 |

**Standalone `trellis_references` is not bound by the acceptance.** A page drops about 106
bytes of `page.completeness` and 69 bytes of sentence, and adds up to 60 bytes per non-empty
paged array. It shrinks with one or two arrays. With all five arrays it can grow by at most
125 bytes, so its fitter charges the markers (§4.2).

### 4.2 Fit and progress

A marker's values belong to the relation and do not depend on the page. Each fitter can
therefore charge a marker's exact bytes to the first marked row of each run while it selects
rows, before deciding where the page ends:

- `src/mcp/projection.rs`, the call-list page fit (incoming and outgoing), for the response
  byte cut;
- `src/mcp/architecture.rs`, `paged`:
  - one marker per non-empty paged array;
  - the grouped external package descriptors that ride beside their rows (#908);
  - the single-row continuation check that recomputes the real frame with `nextOffset` and
    the summary;
- `src/mcp/explore/project.rs` and the section fit in `src/mcp/explore/read.rs`:
  - the first native call row;
  - the first row of each view;
  - the first `observed_user` row;
  - the 24,576-byte architecture page target with its lone-row exception;
  - the 49,152-byte full-detail frame.

The marker carries no cursor, so no cursor digits are charged on rows. `page.nextOffset`'s
digits are charged as they are today.

A lone first row that fits only without its marker takes today's lone-row path: it is
emitted alone when the rule allows, or refused with the typed failure. Every page still
advances by at least one row.

### 4.3 Catalog

| Budget | Effect |
|---|---|
| Code-mode discovery: `DISCOVERY_BYTES` 19,101 (18,941 today) and `EXPLORE_DISCOVERY_BYTES` 1,344 (1,302 today) | **0**: descriptions and advertised envelopes are unchanged; `page` and rows stay bare objects |
| #1744 §4 discovery budgets: `trellis_explore` ≤ 1,664, `default` ≤ 3,584 from the flip, `explore` ≤ 1,728 | **0** for the same reason |
| Advertised Explore entry ≤ 3,072 (≤ 4,096 per #1744) | **0** |
| Full Explore entry ≤ 12,288 (#1684); **11,335 today**, measured by Prime on `tools/list` of the `820a3f17` binary, whose catalog code matches this base | **0**. Explore's full schema leaves native call rows and reference-view rows open (`{"type":"object"}`), and the one closed row type, the producer `ReferenceItem`, never carries a marker. The first draft's +440 came from marking `ReferenceItem` |
| Full `all` catalog: entries total **267,173** bytes (legacy frame 267,218 with LF), under the 507,904-byte headroom line and `CATALOG_BYTES` 524,288 (#1725) | **about +280**. Each call list: −358 (the page copy and its `required` entry), +382 (a closed `ListStatus` definition with a one-line description), +2 × 37 (`list` on its full and compact row), so about +98. `trellis_references`: about −416, +315, +5 × 37, so about +84 |

## 5. Contract

The amendment is
[`1790-list-status-on-first-row.md`](../amendments/mcp-readonly-pilot-contract/1790-list-status-on-first-row.md).
It amends:

- #1740's mirror and its references section, which it supersedes;
- #1674's and #1688's summaries, for the note and the marker;
- #1584's closed output and rows, where rows gain `list` and `Page` loses `completeness`.

Each section carries a pointer to it.

It needs **owner ratification**, not supervisor ratification. It does more than move
existing fields:

- it removes the public `page.completeness`;
- it changes the text of `note` in every tool;
- it adds a field to row DTOs.

## 6. Tests and `toolVersion`

**`toolVersion` 75.** It is the next free value after the provisional 73 (#1775) and 74
(#1788); main is at 72. The supervisor confirms the batch value.

Tests, one per required behavior, at normal size:

1. **Call lists**, compact and full, incoming and outgoing:
   - `callers[0].list` or `calls[0].list` is `{scope:"nativeCalls", status, gapDocuments}`
     from `data.completeness`;
   - no other row, and no `references.items` row, has `list`;
   - `data.page` has no `completeness`;
   - an empty page has no marker;
   - a `segment:"producer"` page has no marker.
2. **A mixed stream** (an Explore call section):
   - a page with native calls then producer references marks only the first native row;
   - a page that starts in the reference segment has no marker;
   - `referenceCoverage` is unchanged.
3. **Explore references:**
   - when `out` rows end mid-page and `in` rows follow, the first row of each view carries
     its own header's values;
   - distinct headers (`out` complete with 0 gaps, `in` partial with N) give distinct
     markers;
   - no marker carries a cursor while `page.nextOffset` is not null.
4. **Observed users**: on a rules page that also holds other rows, only the first
   `observed_user` row is marked.
5. **`trellis_references`**, in all three `groupBy` modes:
   - each non-empty paged array's first row carries the same marker on every page of one
     basis;
   - a page that crosses from `production` into `tests` marks both;
   - package descriptors are not marked.
6. **Projection acceptance.** On fixture answers, these projections keep a `list.status`:
   - `data.callers`;
   - `data.sections[0].rows`;
   - `sections[0].rows.map(x => x.row)`;
   - `.slice(0, 2)` of each.
7. **Notes.** No note ends with the fixed sentence: the call lists, call graph,
   `trellis_references` and every Explore header. `limits` is unchanged.
8. **Byte bound:**
   - a constant test serializes the largest markers (`gapDocuments` at 2⁵³ − 1, or 1 for
     outgoing) and asserts each is below its header's sentence saving, as in §4.1;
   - **a fixed-retained-payload test** compares two outputs with the same retained rows
     and hints. For callers, callees, a two-view references section, observed users and a
     multi-section call:
     - the new response, and the pre-#1740 response, are rendered over one identical set of
       retained rows and hints. The pre-#1740 response has the markers removed, the
       sentences restored and no `page.completeness`;
     - the test asserts the new response is no larger;
     - it does not compare two independent fits of one request, which may retain different
       rows;
   - the same rows never cost more than today in call lists and Explore.
9. **Fit and progress**, in each fitter named in §4.2:
   - at a byte boundary where the marker decides whether a row fits, the page stops before
     the overflowing row;
   - paging from `nextOffset` reaches the end without repeating or skipping a row;
   - a lone row that fits only without its marker takes today's lone-row path;
   - `paged`'s single-row continuation check and grouped package descriptors include the
     marker.
10. **Catalog:**
    - the full schemas define the closed `ListStatus` and allow `list` on the call and
      references row definitions;
    - `page` has no `completeness`;
    - the full Explore entry is unchanged and at most 12,288 bytes;
    - the full catalog stays under the #1725 headroom;
    - the discovery pins pass unchanged;
    - `TOOL_VERSION` is 75.

The existing #1740 tests (`explore_callers_page_summary_names_the_next_offset`, the
completeness tests in `src/mcp/projection/completeness_tests.rs` and the references page
tests) are rewritten to the marker. They pin a dropped invariant.

## 7. Owner questions

1. **A′, A or B** (§3.1). All three remove `page.completeness` and drop the sentence.
   - **A′, recommended:** a scoped status and gap count on the first row; the cursor only in
     `page`. 23 of 74 projections show the status. For the same retained rows and hints,
     every Explore response is smaller than its pre-#1740 shape (§4.1).
   - **A:** A′ plus a row cursor, defined as the enclosing stream's continuation. Same
     visibility, plus a "more pages" signal in peeks. It adds a second cursor copy and is
     not bounded per call.
   - **B:** A′ plus `page.status`. 30 of 74. It adds a second status copy, and a callees
     section's retained payload can exceed its pre-#1740 shape by up to 11 bytes unless
     something else goes.
2. **Remove #1740's public `page.completeness`** from the call lists, `trellis_references`
   and Explore sections.
3. **Drop the note's fixed limits sentence** from every completeness note, including the
   call graph's, keeping `limits`.

The recommendation is A′ with 2 and 3. The design assumes nothing else that needs a ruling.
