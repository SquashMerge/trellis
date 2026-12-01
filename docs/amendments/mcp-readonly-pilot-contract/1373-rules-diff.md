# Amendment (#1373): `trellis_rules_diff`

- **Issue:** [#1373](https://github.com/SquashMerge/trellis/issues/1373)
- **Owner ruling:** add a new read-only MCP tool, `trellis_rules_diff`, kept compact; its bases are retained pins only, under the live rules file on both sides (owner, 2026-12-01; recorded on [#1373](https://github.com/SquashMerge/trellis/issues/1373))
- **Date:** 2026-12-01
- **Ratification:** Ratified by the supervisor on 2026-12-01 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's 2026-12-01 rulings on #1373.
- **Amends:** [Architecture references and reviewed rules (#129)](../../mcp-readonly-pilot-contract.md#architecture-references-and-reviewed-rules-129)

`toolVersion` is **38** (previously 37, #1293). The thirteen earlier tools, their schemas and
their answers are unchanged.

- **One new tool.** `trellis_rules_diff` is entry 14 of the catalog, after
  `trellis_endpoints`. It is read-only (`readOnlyHint` and `idempotentHint` true), like
  `trellis_rules_check`.
- **Input**, closed:
  `{schemaVersion:1,workspace?:string,base:Basis,expectedBasis?:Basis,paths?:string[],limit?:UInt,offset?:UInt}`.
  `base` is required: the earlier revision, an `evidenceBasis` of an earlier result.
  `expectedBasis` is the later revision, by default the admitted head. `paths` are the
  check's anchored source globs. `limit` (1–50, default 20) counts rows per page. A missing
  or malformed `base` is `invalid_request` naming `base`. A `base` sent as a string says
  so, as `expectedBasis` does (#769).
- **Data** is the [rules diff answer](../rules/1373-rules-diff.md#answer), plus the
  required `page:{offset,nextOffset,total}`. Its six arrays form one paged sequence, in
  this order: `new`, `unconfirmed`, `fixed`, `exceptions`, `unknownBySource`, `unchanged`.
  A page holds at most `limit` rows and about 24 KiB, at least one row, and `nextOffset`
  is null on the last page. A lone row larger than the page still answers under the
  65,536-byte response cap; otherwise the call fails `response_too_large`. Counts and the
  other fields are whole on every page. No row carries an `Evidence` object: `sample`
  names one site, and `nextCall` is the ready-made `trellis_rules_explain` call at the
  row's own revision.
- **Envelope.** The envelope is the architecture tools': `partial:true` and `evidenceBasis`
  at the later revision. The `syntaxOnly` warning appears unless `evidenceTier` is
  `mixed`. The summary counts the page's rows.
- **Failures.** The failure schema is `trellis_rules_check`'s. That includes the located
  `invalid_rules` with its `diagnostic`, `rules_not_found`, `bounded_work`, and the #798
  `building` failure. `building` is answered while the owner builds the base, an older
  retained revision, or the head. A released or unknown `base` or `expectedBasis` is
  `revision_conflict` (or `pin_expired`), with no data.
- **Catalog.** The entry adds a compact output schema that shares no `Evidence`
  definitions. The modern `tools/list` frame with the largest request ID grows from
  215,993 to 227,690 bytes (the entry is 11,696 compact bytes). That is under the
  235,520-byte #851 limit, leaving 7,830 bytes.
- **Clients.** `tools/mcp-smoke` calls the tool once, with the rules check's revision as
  both `base` and `expectedBasis`.
