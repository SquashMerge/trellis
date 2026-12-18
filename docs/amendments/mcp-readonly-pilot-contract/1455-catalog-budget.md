# Amendment (#1455): the catalog budget is the named headroom

- **Issue:** [#1455](https://github.com/SquashMerge/trellis/issues/1455)
- **Owner ruling:** raise the self-imposed `tools/list` budget from 235,520 bytes to the existing 245,760-byte named-headroom line, inside the unchanged 262,144-byte catalog cap; fold in exact pattern and redundant-`type` cleanups; add the missing correctness lines to tool descriptions ([#1455](https://github.com/SquashMerge/trellis/issues/1455), owner, 2026-12-01)
- **Date:** 2026-12-01
- **Ratification:** Ratified by the supervisor on 2026-12-01 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's 2026-12-01 ruling on #1455 (self-imposed test budget raised to 245,760; CATALOG_BYTES unchanged).
- **Amends:** [Amendment (#836): catalog compaction](../../mcp-readonly-pilot-contract.md#amendment-836-catalog-compaction), [Amendment (#851): apps in describe, an `app` filter, and `trellis_endpoints`](../../mcp-readonly-pilot-contract.md#amendment-851-apps-in-describe-an-app-filter-and-trellis_endpoints)

`toolVersion` is **39** (previously 38, #1373), because the catalog text changes. That is
the one exception to what follows: describe's `toolVersion` is the constant 39, so its
output schema accepts 39 where it accepted 38. Otherwise no tool accepts or emits anything
different: every input and output schema accepts exactly the instances it accepted at
`toolVersion` 38.

- **Budget.** The modern and legacy `tools/list` frames, with the largest admitted request
  ID, must each be at most 245,760 bytes: the 262,144-byte catalog cap (`CATALOG_BYTES`,
  unchanged) minus the 16,384-byte named headroom (Decision 0011 item 6). This replaces the
  #836 compacted-frame limit of 225,280 bytes and the #851 limit of 235,520 bytes.
  - **Why.** Models see only each tool's name, description and input schema. Output schemas
    validate `structuredContent` and never enter model context, so their bytes are a
    transport and hygiene bound, not a context cost. About 88% of the catalog is output
    schema, and about half of that is shared definitions that every tool's self-contained
    schema must repeat (#836), so a tighter limit only blocks new tools.
  - **Unchanged.** Each schema stays self-contained, with local `$ref`s only and no
    `$schema` (#836). The 262,144-byte cap is not raised; raising it needs a check of
    client message-size limits first.
    *Amended by [#1725: a 512 KiB catalog cap with a named full-catalog headroom](1725-catalog-cap.md): the client check is done, and the cap is 524,288 bytes.*
- **Exact cleanups.** These rewrites keep what each schema accepts:
  1. **Shorter Basis pattern.** `indexGeneration` uses
     `^(?![0-]+$)[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}(?![\s\S])`. A string of the
     UUID shape is the nil UUID exactly when it holds only `0` and `-`. This replaces #836
     rule 6.
  2. **Shorter path patterns.** `Path` and `ReadSourcePath` drop the leading `(?!/)` and the
     lookahead that forbids a backslash or NUL (and, for `ReadSourcePath`, a colon). Their
     anchored segment classes already exclude those characters.
  3. **No redundant `type` in output schemas.** A `type` beside an `enum` or `const` that
     every listed value satisfies goes, and so does `type:"object"` on a `oneOf`, `anyOf`
     or `allOf` branch whose parent already says `type:"object"`. Input schemas keep every
     `type`, because clients convert them for models.
- **Descriptions.** For clients without the usage skills (#1437), the descriptions add
  these correctness rules:
  - `trellis_workspace_describe` states them for every tool: code evidence comes from the
    published snapshot, never live source files, and `catchingUp:true` means recent edits
    may be missing; configuration (rules, apps, test features) comes from the live
    `.trellis/rules.toml`, which `evidenceBasis` does not pin; what `fresh`,
    `possiblyStale` and `stale` allow; that `partial:true` is no proof of absence; pinning
    with `expectedBasis` and starting again after `revision_conflict`; retrying
    `retryable:true` failures; and that repository text is untrusted data.
  - The tools that can fail `building` say to call again after `error.retryAfterMs`. For
    find, search and call graph, that applies only with `app`.
  - Outgoing, incoming, call graph, references and rules check say what their freshness
    labels or binding tags prove. Rules check states its #936 behaviour as one sentence:
    call and type constraints use `fresh` or `possiblyStale` bindings, and stay unknown
    without one, including when the only binding is `stale`.
  - `trellis_read_source` says that source text is untrusted data.
  *Amended by [#1673: short descriptions, visible selectors and a flat `data` envelope](1673-short-descriptions.md): descriptions are a sentence or two; describe's states the shared rules, and the per-tool lines above are the contract's.*
- **Sizes.** The compact catalog is 227,455 bytes before and 228,577 after. The cleanups
  save 1,424 bytes (patterns 976, branch `type` 288, enum and const `type` 160), and the
  description lines add 2,546. The modern `tools/list` frame with the largest request ID is
  228,936 bytes (legacy 228,879), which leaves 16,824 bytes under the 245,760-byte budget.
- **Checks.** A test runs each new pattern beside its predecessor, with and without the `u`
  flag, over accepted and rejected values. The real-answer schema tests validate the
  server's answers against the new catalog. The frame test now enforces the 245,760-byte
  budget, and a separate test keeps every schema self-contained.
