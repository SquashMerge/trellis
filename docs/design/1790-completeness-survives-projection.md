# Design note: completeness that survives projection (#1790)

**Status:** Proposed. The contract text is the proposed
[amendment](../amendments/mcp-readonly-pilot-contract/1790-list-status-on-first-row.md), for
owner ratification: it removes #1740's `page.completeness` and changes the text of the
completeness `note`. [Owner questions](#7-owner-questions) lists what needs a ruling. No code
changes until the design clears review.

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
4. measures the byte cost against Explore's pre-#1740 payload and the catalog budgets;
5. names the contract changes, tests and `toolVersion`.

The benchmark analysis is private. This note uses aggregate counts only.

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
`coverageIncomplete`. There is no `page`. #1740 left the graph unchanged, and this design
leaves it unchanged too (§3.4).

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
  projections that dropped rows, and other queries. A `nextOffset` on the first row reaches
  the peeks among them.

## 3. Proposal

### 3.1 Options weighed

The count is how many of the 74 projected completeness-bearing results would show a status.
"Harm" is what the option breaks in the observed code.

| Option | Shows | Harm | Bytes per list |
|---|---:|---|---:|
| Today: #1740's `page.completeness` | 23 | none | +105 |
| **A. `list` marker on the first row; `page` is paging only** | **23** (keeps the 16 that also keep rows; gains 7 of the 11 rows-only results, the other 4 being call graphs or a filter that may drop the first row; loses 7 page-only) | none | **+64** |
| B. A, and `page` keeps a status too | 30 | none, but two compact copies | about +100 |
| Flag on the last row | 18 (head slices drop it) | none | +64 |
| Sentinel last row | about 18 | `rows.length` counts it, and 4 projections count rows. Field picks yield a tuple of nulls, `x.row.*` on a row-less sentinel throws, and path sets gain `undefined` | about +70 |
| Row array becomes `{items, status}` | about 15 (only where the container is returned whole) | every `.map`, `.filter` and `.slice` on the array throws (82 uses) | about +30 |
| Flag on every row | about 24 (also survives filters) | none | +64 per row, about 3.2 KB for 50 rows |

The sentinel and the object wrapper break the projections that the benchmark shows agents
write most often, so they are out. A flag on every row breaks the payload acceptance. The
first row beats the last because agents peek at heads.

### 3.2 Recommendation: option A

Carry one compact **list marker** on the **first row** of each list, and put `page` back to
paging only:

```
list:{status:"complete"|"partial", nextOffset:UInt|null, gapDocuments:UInt}
```

- **`status` and `gapDocuments`** are the fields of the answer's summary, equal by
  construction on every page. `gapDocuments > 0` is the "could hide a site" signal, and
  `coverageIncomplete` fires on it. #1795 will add `textual` to `status` here when it
  lands.
- **`nextOffset`** is the page's `nextOffset`, the paging marker: more rows of this list exist
  exactly when it is not null. It is the same value as in `page`, which is still the cursor.
- **Not copied:** `truncated` (non-null `nextOffset` covers it), `boundSites` and
  `unprovenSites` (rows already carry per-row proof as `bindingMatch` or `disposition`), and
  `gaps`, `limits` and `note`.
- **Where:**
  - call lists: `callers[0]` or `calls[0]`, and `references.items[0]` when the page holds
    producer reference rows;
  - `trellis_references`: the first row of each non-empty paged array (`modules`,
    `production`, `tests`, `unresolved`, `externalPackages`, or `groups`), because agents
    project a single array;
  - Explore `callers` and `callees` with a summary: `rows[0].row.list`, whatever the first row
    is. It goes inside `row`, not on the tag wrapper, so `rows.map(x => x.row)` keeps it;
  - Explore `references`: the first row of each `view` on the page, with that view's header
    values;
  - observed users: the first `observed_user` row, with the `users` header's values.
- **Nowhere else.** No other row carries it, and `meta.defaults` never holds it. An empty row
  array carries none: an agent that projects only rows sees `[]`, as today, and the summary,
  labels and `page` still answer. Endpoint callers and other sections without a summary carry
  none.
- **One canonical summary.** The full summary stays where it is (`data.completeness`, or
  the Explore header). The marker is the one compact copy, and `page.completeness` is removed
  everywhere.

**Why A rather than B.** On this run A shows the status in as many projections as today, 23
of 74, at about 40 fewer bytes per list. It trades the 7 projections that keep only `page`
and picks for the 7 that keep only rows. A is the option that meets the issue's acceptance:
a rows-only or section-items-only projection shows the status. A is also the one that keeps
a single compact location. B shows the most (30), at a second compact copy of about 36 bytes
per page, and it still fits under the pre-#1740 payload once §3.3 is applied. The numbers
come from one run and are small, so this is [owner question 1](#7-owner-questions).

### 3.3 Paying for the marker: drop the note's fixed sentence

The marker is about 64 bytes, so a callers or callees section would sit about 40 bytes
above its pre-#1740 size if nothing else changed. A references section would sit 64 bytes
above per view, because #1740 gave references sections no copy. The completeness `note`
ends with a fixed sentence that only restates `limits`:

| Relation | Sentence | Bytes |
|---|---|---:|
| callers | "Not seen by a name match: aliases, function values, re-exports, dynamic dispatch, implicit calls, procedural macros." | 117 |
| callees | "Not seen: dynamic dispatch targets, implicit calls, procedural macro output." | 77 |
| references | "Structural conventions are not compiler resolution; see limitations." | 69 |

Remove the sentence in every tool and both detail modes. `limits` keeps the codes, and the
codes follow #1672's precedent of compact codes over prose. The grep follow-up analysis
also found the callers sentence misleading. "Not seen by a name match" implies that a name
match ran and found nothing, but the answer never says what it found.

### 3.4 Unchanged

- **The call graph.** Its `nodes[0]` is the root, which the common projections drop
  (`nodes.slice(1)`, `nodes.filter(n => n.depth)`). Of the 15 graph projections with no
  visible completeness, 12 pick fields or aggregate. A head marker would reach one.
  `data.result.partial`, `truncated` and `frontier` stay as #1740 left them.
- Every summary field other than the note text; labels; warnings, including
  `coverageIncomplete`; `referenceCoverage` (a separate relation); paging semantics and
  bounds.
- **Tool descriptions and the advertised envelopes**, so code-mode discovery is unchanged. A
  description line telling agents to keep `page` was considered and rejected. Explore's
  discovery pin has 42 bytes of headroom, and the 12-19 run shows that agents saw `page`'s
  completeness in raw output and still picked `.total`.

## 4. Budgets

### 4.1 Explore per-call payload against the pre-#1740 shape

I applied the proposal to the run's actual Trellis outputs. The pre-#1740 shape is today's
output without `page.completeness`. All bytes are compact JSON.

| Results | n | Pre-#1740 median | Today median | Proposed median | Proposed − pre-#1740 (median, min, max) | Proposed − today (median) |
|---|---:|---:|---:|---:|---|---:|
| Explore, compact, with a summary | 22 | 12,479 | 12,585 | 12,426 | −53, −117, −9 | −159 |
| Explore, full | 1 | 18,102 | 18,207 | 18,049 | −53 | −158 |
| `trellis_incoming_calls` | 6 | 7,099 | 7,204 | 7,045 | −55 | −160 |

Each section nets out as follows:

| Section | Change from today | Change from the pre-#1740 shape |
|---|---|---|
| Native `callers` | −105 − 117 + 64 = −158 | −53 |
| Native `callees` | −105 − 77 + 64 = −118 | −13 |
| References, per view with rows | −69 + 64 = −5 | −5 |

So **every Explore call with a completeness-bearing section is smaller than before #1740**,
and the acceptance holds by construction. A test pins it (§6). A standalone references
page shrinks by about 110 bytes with one non-empty paged array. With three, it grows by
about 18 bytes. The acceptance does not bound standalone payloads.

### 4.2 Catalog

| Budget | Effect |
|---|---|
| Code-mode discovery: `DISCOVERY_BYTES` 19,101 (18,941 today) and `EXPLORE_DISCOVERY_BYTES` 1,344 (1,302 today) | **0**: descriptions and advertised envelopes are unchanged; `page` and rows stay bare objects |
| #1744 §4 discovery budgets: `trellis_explore` ≤ 1,664, `default` ≤ 3,584 from the flip, `explore` ≤ 1,728 | **0** for the same reason |
| Advertised Explore entry ≤ 3,072 (≤ 4,096 per #1744) | **0** |
| Full Explore entry ≤ 12,288 (#1684); 11,396 at its last recorded measure, `toolVersion` 69 | **about +440**: the closed `ListStatus` definition (about 403 bytes with its description) and `list` on `ReferenceItem` (37). Estimated at 11,836, which leaves about 450. The build measures it; the description can shrink by about 100 bytes if needed |
| Full catalog ≤ 507,904 headroom line under `CATALOG_BYTES` 524,288 (#1725); 255,640 at #1725 | **about +500**: each call list −358 (the page copy and its `required` entry) + 403 + 3 × 37 ≈ +156; references ≈ +200 (its paged row definitions each take `list`). Explore is not in the `all` set |

## 5. Contract

The amendment is
[`1790-list-status-on-first-row.md`](../amendments/mcp-readonly-pilot-contract/1790-list-status-on-first-row.md).
It amends:

- #1740's mirror and its references section, which it supersedes;
- #1674's and #1688's summaries, for the note;
- #1584's closed output and rows, where rows gain `list` and `Page` loses `completeness`.

Each section carries a pointer to it.

It needs **owner ratification**, not supervisor ratification. It does more than move
existing fields:

- it removes the public `page.completeness`, and with it the page copies of `truncated`,
  `boundSites` and `unprovenSites`;
- it changes the text of `note`;
- it adds a field to row DTOs.

## 6. Tests and `toolVersion`

**`toolVersion` 75.** It is the next free value after the provisional 73 (#1775) and 74
(#1788); main is at 72. The supervisor confirms the batch value.

Tests, one per required behavior, at normal size:

1. **Call lists**, compact and full, incoming and outgoing:
   - `callers[0].list`, or `calls[0].list`, equals the summary's `status` and
     `gapDocuments` and the page's `nextOffset`;
   - no other row has `list`;
   - `data.page` has no `completeness`;
   - an empty last page has no marker;
   - a page whose producer references are listed marks `references.items[0]`;
   - a middle page and a pinned last page (#1700) carry the status the summary carries.
2. **`trellis_references`**, in all three `groupBy` modes: each non-empty paged array's first
   row carries the same marker, on every page of one basis.
3. **Explore `callers` and `callees`**, in both detail modes:
   - the marker sits in `rows[0].row`;
   - `page` is `{offset, nextOffset, total}`;
   - a page that starts in the producer reference segment marks that reference row;
   - endpoint callers carry no marker;
   - `meta.defaults` never holds `list`.
4. **Explore `references` and observed users**: the first row of each view carries that
   view's header values.
5. **Projection acceptance.** On fixture answers, these projections keep a
   `list.status`:
   - `data.callers`;
   - `data.sections[0].rows`;
   - `sections[0].rows.map(x => x.row)`;
   - `.slice(0, 2)` of each.

   A Node test in `tests/mcp-catalog-sdk.test.mjs`, or a Rust test that serializes those
   paths, both work.
6. **Notes**: no note ends with the fixed sentence, and `limits` is unchanged.
7. **Payload**: for fixture `callers`, `callees` and `references` sections, the answer is no
   larger than the same answer with the marker removed and the sentence restored. That is
   the pre-#1740 shape.
8. **Catalog**:
   - the full schemas define the closed `ListStatus` and allow `list` on the listed row DTOs;
   - `page` has no `completeness`;
   - the full Explore entry is at most 12,288 bytes;
   - the full catalog stays under the #1725 headroom;
   - the discovery pins pass unchanged;
   - `TOOL_VERSION` is 75.

The existing #1740 tests (`explore_callers_page_summary_names_the_next_offset`, the
completeness tests in `src/mcp/projection/completeness_tests.rs` and the references page
tests) are rewritten to the marker. They pin a dropped invariant.

## 7. Owner questions

1. **A or B** (§3.2). Under A, `page` is paging only and the first row carries the one
   compact status. Under B, `page` also keeps a status. On this run, A shows the status in
   23 of 74 projections and B in 30. Both stay under the pre-#1740 payload.
2. **Remove #1740's `page.completeness`.** This removes public fields, including the page
   copies of `truncated`, `boundSites` and `unprovenSites`. Under B, a smaller copy stays.
3. **Drop the note's fixed limits sentence** in every tool and detail mode, keeping
   `limits`.

The recommendation is A with 2 and 3. The design assumes nothing else that needs a ruling.
