# Amendment (#1590): small advertised output schemas

- **Issue:** [#1590](https://github.com/SquashMerge/trellis/issues/1590)
- **Owner ruling:** each tool advertises a small output envelope by default; the full, closed schemas stay in the code and tests and are documented in the contract; `trellis mcp --full-output-schemas` advertises the full schemas, and there is no schema resource; nothing a tool accepts or returns changes ([ruling](https://github.com/SquashMerge/trellis/issues/1590#issuecomment-7482595092), owner, 2026-12-07)
- **Date:** 2026-12-07
- **Ratification:** Ratified by the supervisor on 2026-12-08 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's #1590 ruling of 2026-12-07 (small advertised envelope by default, full schemas behind `--full-output-schemas`, no schema resource). Text reviewed against the implementation at 85cdc2fa (PR #1596), with the supervisor-accepted 6,144-byte budget for `trellis_rules_explain`
- **Amends:** [Amendment (#836): catalog compaction](../../mcp-readonly-pilot-contract.md#amendment-836-catalog-compaction)

`toolVersion` is **49** (previously 48, #1568), because the catalog changes. That is the one
change to what a tool returns: describe's `toolVersion` is the constant 49. Otherwise no tool
accepts or returns anything different: input schemas, `structuredContent`, the text summaries
(including "full result in structuredContent"), errors, paging and freshness labels are all
unchanged.

- **Why.** This supersedes #1455's sentence "Models see only each tool's name, description and
  input schema. Output schemas validate `structuredContent` and never enter model context, so
  their bytes are a transport and hygiene bound, not a context cost." That holds for a classic
  MCP client, not for a code-mode client. In the #1377 benchmark pilot, OpenCode in code mode
  found tools with a `search` that returns TypeScript signatures, and generated each
  signature's return type from the tool's `outputSchema`: about 90% of each signature, and a
  median of 54 KB of lookup output per session. For those clients output schemas are most of
  Trellis's context cost.
- **What `tools/list` advertises.** By default each tool's `outputSchema` is a small, open
  envelope, derived from the tool's full schema by one rule shared by every tool
  (`src/mcp/output_envelope.rs`):
  - `{type:"object", properties}`, naming those of `schemaVersion`, `requestId`, `catchingUp`,
    `evidenceBasis`, `partial`, `truncated`, `data` and `error` that the full schema has.
    Other top-level fields (for example a failure's `workspace`) are allowed, not named.
  - Each named field, and each top-level key of `data`, is typed loosely: the union of the
    JSON types the full schema allows there, as `type`, with `items:{type}` for an array.
    Where the full schema doesn't say (no `type`, `const`, `enum`, local `$ref`, `oneOf` or
    `anyOf` to read, or `prefixItems`), the field accepts any value.
    *Amended by [#1673: short descriptions, visible selectors and a flat `data` envelope](1673-short-descriptions.md): `data` is typed like the other named fields; its keys are no longer described (owner, 2026-12-13).*
    *Amended by [#1698: `data`'s top-level keys and a full-detail Explore frame](1698-data-keys-and-full-detail-bound.md): `data`'s top-level keys are named again, except seventeen bookkeeping keys, each with a coarse type (an integer is a number) and nothing deeper (owner, 2026-12-14 and 2026-12-15).*
  - No `$defs`, `$ref`, `oneOf`, `anyOf`, `allOf`, `if`, `const`, `required` or
    `additionalProperties:false`. Every object is open.

  So the envelope accepts every instance the full schema accepts: `structuredContent` always
  validates against it.
- **The full schemas.** Each tool's full, closed output schema, as the earlier sections and
  amendments describe it, stays the contract of what the tool returns. The tests validate
  every real answer against it. `trellis mcp --full-output-schemas` makes that connection's
  `tools/list` advertise the full schemas instead, for clients that validate with them or
  generate code from them; the catalog is fixed for the life of the process. There is no
  schema resource: resource listings are model-visible, and a client that wants the full
  schemas wants them at `tools/list` time. The relay carries the flag to the daemon in its
  attach request.
  *Amended by [#1682: advertised input schemas without bounds](1682-input-envelope.md): the flag also advertises the full input schemas; by default input schemas leave out their bounds.*
- **Budget.** Each default catalog entry (name, description, annotations, input schema and
  envelope) is at most 4,096 bytes, except `trellis_rules_explain` at 6,144 bytes: its input
  schema, which this amendment leaves unchanged, is 3,966 bytes on its own. The default
  `tools/list` frame, with the largest admitted request ID, is at most 65,536 bytes. The
  #1376 253,952-byte frame budget still bounds the full catalog, and the 262,144-byte
  `CATALOG_BYTES` cap is unchanged.
  *Amended by [#989: ranked callable metrics](989-ranked-callable-metrics.md): the opt-in full catalog is bounded by `CATALOG_BYTES`, not the 253,952-byte budget; default budgets are unchanged.*
  *Amended by [#1725: a 512 KiB catalog cap with a named full-catalog headroom](1725-catalog-cap.md): `CATALOG_BYTES` is 524,288 bytes, and the full catalog keeps a 16,384-byte headroom under it.*
- **Sizes.** The default catalog is 43,317 bytes, against 245,607 for the full one (compact
  JSON); its output schemas are 12,130 bytes against 214,420. The modern `tools/list` frame
  with the largest request ID is 43,690 bytes by default (legacy 43,633), and 245,980 (legacy
  245,923) with `--full-output-schemas`. Per tool, entry and output schema, full then default:

  | Tool | Entry | Output schema |
  | --- | ---: | ---: |
  | `trellis_workspace_describe` | 12,388 → 3,107 | 9,977 → 696 |
  | `trellis_find_symbols` | 12,816 → 2,304 | 11,164 → 652 |
  | `trellis_search_symbols` | 14,125 → 2,321 | 12,510 → 706 |
  | `trellis_declaration` | 14,672 → 1,999 | 13,490 → 817 |
  | `trellis_outgoing_calls` | 20,582 → 2,928 | 18,589 → 935 |
  | `trellis_incoming_calls` | 20,950 → 2,995 | 18,959 → 1,004 |
  | `trellis_read_source` | 5,476 → 1,916 | 4,071 → 511 |
  | `trellis_call_graph` | 26,833 → 3,391 | 24,259 → 817 |
  | `trellis_references` | 23,560 → 3,214 | 21,496 → 1,150 |
  | `trellis_rules_check` | 28,742 → 3,725 | 26,134 → 1,117 |
  | `trellis_rules_explain` | 29,622 → 5,690 | 24,973 → 1,041 |
  | `trellis_show` | 5,318 → 2,552 | 3,189 → 423 |
  | `trellis_endpoints` | 7,888 → 2,442 | 6,024 → 578 |
  | `trellis_rules_diff` | 12,936 → 3,133 | 10,847 → 1,044 |
  | `trellis_rules_for` | 9,699 → 1,600 | 8,738 → 639 |
- **Checks.** The default and full catalogs each have a reviewed golden
  (`tests/fixtures/mcp/catalog-envelope.json` and `catalog.json`, both written by
  `tools/bless-mcp-fixtures`), and a test checks they differ only in `outputSchema`. One
  test per tool validates that tool's real answers, on a published checkout, against both its
  advertised envelope and its full schema; every other test that validates real answers or
  sampled failures now checks both too. A per-entry budget test enforces the budget above, a
  protocol test checks what `trellis mcp` advertises with and without
  `--full-output-schemas`, and the pinned MCP SDK accepts both catalogs.
- **Unchanged:** every tool, input schema, answer, bound, description and the catalog's order.
  Each full schema stays self-contained (#836); an envelope has no references at all.
