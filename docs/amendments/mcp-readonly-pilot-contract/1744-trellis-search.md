# Amendment (#1744): `trellis_search`, and the `preview` tool set

- **Issue:** [#1744](https://github.com/SquashMerge/trellis/issues/1744), slice 5 ([#1853](https://github.com/SquashMerge/trellis/issues/1853))
- **Owner ruling:** a new `trellis_search` subsumes `trellis_search_symbols` and `trellis_find_symbols` and returns Explore-ready targets; the owner accepted the approved design's recommendations on 2026-12-17 ([design](../../design/1744-explore-first-surface.md), [PR #1751](https://github.com/SquashMerge/trellis/pull/1751))
- **Date:** 2026-12-17
- **Ratification:** ratified 2026-12-24 by the supervisor, under the owner's delegation
- **Amends:** [`trellis_find_symbols` (W2)](../../mcp-readonly-pilot-contract.md#trellis_find_symbols-w2), [`trellis_search_symbols` (#211)](../../mcp-readonly-pilot-contract.md#trellis_search_symbols-211), [#715 compact find and search](../../mcp-readonly-pilot-contract.md#amendment-715-compact-find-and-search-result-language-scope-rows), [#1674 labels](1674-answer-completeness.md#labels), [#1702 candidate labels](1702-labelled-lookup-candidates.md#candidate-labels), [#1597 tool catalog](1597-default-catalog-without-read-source.md#tool-catalog), [#1744 hook rendering selection](1744-explore-profile-text.md#events-and-hook-rendering)

`trellis_search` finds declarations by name or by meaning and returns targets for
`trellis_explore`. It exists only in the new `preview` tool set. The two classic tools, their
rules and the sets that hold them are unchanged. `toolVersion` is **81** (previously 80).

## Input

`{schemaVersion:1, query, workspace?, match?:"auto"|"name"|"meaning",
role?:"any"|"production"|"test", app?, limit?:UInt, expectedBasis?}`, closed.

- `match` defaults to `auto`. `limit` is 1–50 and defaults to 10 in every mode.
- `query` is 1–1024 UTF-8 bytes, or 1–256 with `match:"name"`.
- `role` with `match:"name"` is `invalid_request`, whatever its value: W2 has no role filter.
- There is no `offset`, `lookupKey` or `compact`. No mode has a cursor, Explore resolves
  exact keys, and rows are always compact.

## Modes

- **`name`** is W2: its matching, tiers, order, one-row lookahead and
  [#851](../../mcp-readonly-pilot-contract.md#amendment-851-apps-in-describe-an-app-filter-and-trellis_endpoints)
  scan of the first 500 ranked names with `app`.
- **`meaning`** is #211: `role` filters each arm before its depth cutoff, Decision 0018 fuses
  the arms, and `app` then filters the fused hits, before `limit`.
- **`auto`** is `meaning` alone, unless the query is 1–256 bytes without whitespace. Then the
  page starts with the **exact-name tier**: W2's rows whose ASCII case-folded name equals the
  folded query, selected by `app` as W2 selects them (the 500-name scan included), then
  filtered by `role`, in W2's order. It takes at most `limit` rows. The `meaning` hits it does
  not hold fill the rest of the page in their own order.

For equal arguments and an equal explicit `limit`, before fitting to the frame, `name` holds
`trellis_find_symbols`' rows and `meaning` holds `trellis_search_symbols`' rows, in order.

*Amended by [#2103: an exact name answers with exact matches only](2103-exact-name-answers.md).*

## Data

`{match, hits, completeness?, searchIndex?, exactName?, defaults?}`, closed. `match` is the
mode the call asked for.

*Amended by [#1935: a note in every search answer](1935-search-answer-note.md): `data` also has `note`.*

- **Hit:** `{kind:"symbol", target:SyntaxId, label?:Text, name:Text|null, symbolKind, role,
  path, line:UInt|null, rank, matchedBy}`.
  - `target` is the declaration's syntax ID. Explore resolves it to exactly that declaration.
  - `label` is the stable lookup key, as #1702 gives a candidate, and is absent without one.
    Explore may resolve it to candidates, `target` among them.
  - `line` is the declaration's first line, and `rank` counts the page's hits from 1.
  - `matchedBy` is a nonempty subset of `name`, `lexical` and `vector`, in that order. A row
    of the exact-name tier that the ranking also holds names every arm. Every `name` row has
    `["name"]`, an ID-substring match included.
- **`defaults`** follows #1672's [section defaults](1672-slim-compact-rows.md#section-defaults):
  for `kind`, `symbolKind`, `role`, `path` and `matchedBy`, a value that at least two hits
  share, the most common one, is written once, and a hit leaves out a field equal to it.
- **`completeness`** is present with `name` only: `{status, truncated, gapDocuments, gaps,
  limits:["procMacros"], note}`, from #1674's probe for find, its syntax-ID rule included.
  `gaps` holds at most three `{path, line}`. `status` is `complete` exactly when `truncated`
  is false and `gapDocuments` is 0, else `partial`. A full 500-name scan is `truncated`.
- **`searchIndex`** is present with `meaning` and `auto`: #211's `state`, `declarations`,
  `embedded`, `lexical` and `unavailableReason`.
- **`exactName`** is present exactly when an `auto` query took the exact-name tier:
  `{status, note}`.

  | `status` | Meaning |
  |---|---|
  | `all` | Every exact-name match in the selection is listed. |
  | `more` | Known exact-name matches are left out, by `limit` or by the response bytes. |
  | `unknown` | The app scan stopped at 500 names, so matches past it are unknown. It wins over the others. |

  `note` says what `match:"name"` adds: prefix and substring matches, without `role`, over the
  same 500-name app scan. It promises no more than that.

*Amended by [#2103: an exact name answers with exact matches only](2103-exact-name-answers.md).*

*Amended by [#2103: up to three exact matches show their first lines](2103-code-in-search.md).*

*Amended by [#2104: a single exact match also lists its first callers](2104-callers-in-search.md).*

## Envelope and bounds

The envelope is the common one, with `evidenceBasis`. Its `coverageIncomplete` and
`syntaxOnly` warnings are find's for `name` and search's for the other modes.

- **`truncated`** is true for four causes only: a clip by bytes; more matches than `limit`;
  an `exactName` status of `more` or `unknown`; or, for `name` with `app`, a full 500-name
  scan, even when no hit is listed. `truncationReason` is `response_bytes` when bytes clipped
  the page, else `limit`. As in #211, a match past an arm's depth cutoff is not flagged.
- **`partial`** follows `completeness.status` for `name`. For the other modes it is #211's
  whole-scope rule, or `truncated`.
- **Fit.** The answer is the longest prefix of the page whose JSON-RPC line fits 65,536
  bytes. When no hit fits, `hits` is `[]` with `truncated:true` and `response_bytes`, and
  `name` is `partial`. A tool's own frame decides its prefix, so this one can hold more rows
  than the classic tool.
- **Failures** are the common codes and `invalid_request`; `not_found` for an unknown `app`;
  `building`, `invalid_rules` and `bounded_work` with `app`; `index_not_ready`,
  `revision_conflict` and `deadline_exceeded`. No message names a tool that `preview` lacks.
  In place of #851's text, an unknown `app` answers "No app of this checkout has that name or
  manifest path; trellis_explore {target:".",kind:"workspace",aspects:["declaration"]} lists
  them", and a malformed one points to the same call.

*Amended by [#2103: an exact name answers with exact matches only](2103-exact-name-answers.md).*

*Amended by [#2104: a single exact match also lists its first callers](2104-callers-in-search.md).*

## The `preview` set

*Amended by [#1744: one tool set, Explore, search and show](1744-tool-profiles.md): this is the only set.*

*Amended by [#1744: `trellis_show` on Explore targets](1744-show-targets.md): the set also holds the retargeted `trellis_show`, and its discovery budget is 3,584 bytes.*

`trellis mcp --tools preview` lists and accepts exactly `trellis_explore` and
`trellis_search`, in both protocol modes. It is the next default set, offered for trial: no
other route selects its tools. `trellis install` has no way to write it, and doctor never recommends
it. No other set gains `trellis_search`.

Its text is the `explore` set's: no skills (an empty list, and a skill URI is the protocol
error `-32602`), and event, prompt and `nextCall` text that names Explore calls only, never
`trellis_search`. `trellis events pending --tools`, and the daemon's `toolSet` for it, also
accept `preview`, which renders `explore`'s sentences; nothing else about the poll changes.

**Budgets.** `trellis_search`'s code-mode discovery entry is at most 1,000 bytes and its
description at most 256. Code-mode discovery of `preview` is at most 2,702 bytes. Its
`tools/list` frame, with the largest request ID, is at most 16,384 bytes in both protocol
modes. With `--full-output-schemas` it stays under #1725's catalog cap and headroom.

**Measured** on this repository at `05224af9e`, without an embedding model, over three
one-word and two multi-word queries, as whole JSON-RPC lines:

| Page | `trellis_search` | Classic tool, `compact:true` |
|---|---|---|
| `meaning`, 10 hits | 2,575–2,943 bytes | 4,381–5,222 bytes |
| `meaning`, 50 hits | 8,898–10,557 bytes | 16,058–17,887 bytes |
| `name`, 10 hits | 2,839–3,150 bytes | 4,091–4,414 bytes |
| `auto`, 10 hits | 2,686–3,041 bytes | – |
| `auto`, 50 hits | 9,902–10,766 bytes | – |

## Interpretations

The approved design leaves these open. The supervisor accepted them.

1. **`searchIndex` has five fields.** It leaves out #211's `modelId`, `modelName` and
   `backend`, which say nothing about an answer's coverage. `trellis status`,
   Explore's workspace `declaration` and `trellis_workspace_describe` still report the model's name and revision and the backend.
   **The model's ID (`modelId`) is reported only by `trellis_search_symbols`,** so slice 9,
   which removes that tool, must first give it another home or drop it on purpose.
2. **The basis key is `evidenceBasis`,** the contract's common key; Explore spells its own
   `basis`. The values are the same: a basis from either tool works as `expectedBasis` in the
   other.
3. **`name` and `line` can be null,** for an unnamed declaration and for one without lines.
   Such a hit still has its `target`.
4. **`defaults`** takes #1672's rule as it stands (the most common value of at least two),
   which the design cites, not only values that every row shares.
5. **`trellis events pending --tools preview` is accepted,** although the design says that
   `preview` is reachable only through `trellis mcp --tools preview`. It selects one poll's
   wording, not a tool set.
