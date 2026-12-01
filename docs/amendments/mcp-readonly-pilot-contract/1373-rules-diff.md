# Amendment (#1373): `trellis_rules_diff`

- **Issue:** [#1373](https://github.com/SquashMerge/trellis/issues/1373)
- **Owner ruling:** add a new read-only MCP tool, `trellis_rules_diff`, kept compact; its bases are retained pins only, under the live rules file on both sides; and the server adds an explicit `workspace` (and a pinned check's `expectedBasis`) to `trellis_rules_check`'s `nextCall`, superseding #769's "the caller adds the same one" (owner, 2026-12-01; recorded on [#1373](https://github.com/SquashMerge/trellis/issues/1373))
- **Date:** 2026-12-01
- **Ratification:** Ratified by the supervisor on 2026-12-01 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's 2026-12-01 rulings on #1373.
- **Amends:** [Architecture references and reviewed rules (#129)](../../mcp-readonly-pilot-contract.md#architecture-references-and-reviewed-rules-129), [Amendment (#769)](../../mcp-readonly-pilot-contract.md#amendment-769-rules-tools-point-to-the-next-call)

`toolVersion` is **38** (previously 37, #1293). Except as
[Hints name the checkout](#hints-name-the-checkout) describes for `trellis_rules_check`'s
`nextCall`, the thirteen earlier tools, their schemas and their answers are unchanged.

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
  names one site. A row carries `nextCall`, the ready-made `trellis_rules_explain` call at
  the row's own revision, when that call is valid; otherwise it is absent.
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
  215,993 to 227,814 bytes. The new entry is 11,732 compact bytes. `trellis_rules_check`'s
  `nextCall` schema gains the optional `workspace` and `expectedBasis` (88 bytes). The
  total is under the 235,520-byte #851 limit, leaving 7,706 bytes.
- **Clients.** `tools/mcp-smoke` calls the tool once, with the rules check's revision as
  both `base` and `expectedBasis`.

## Hints name the checkout

When a call names its `workspace`, every `nextCall` it returns carries that same `workspace`
among its arguments. Replaying the hint exactly then reads the hint's pin from the checkout
the call selected, not from the launch checkout. A check pinned by `expectedBasis` returns
hints that carry that pin as well, so they explain the revision the check read. A diff's
hints always carry their own side's pin. This holds for `trellis_rules_diff`, and for
`trellis_rules_check` too. By owner ruling (owner, 2026-12-01; recorded on
[#1373](https://github.com/SquashMerge/trellis/issues/1373)) it supersedes the
[#769](../../mcp-readonly-pilot-contract.md#amendment-769-rules-tools-point-to-the-next-call)
sentence that a caller adds the check's `workspace` and `expectedBasis` itself: the hint's
arguments may now carry both, and the check's output schema allows them. A call that names
no `workspace` gets hints that name none, and an unpinned check's hints name no pin. Both
are added before paging, so each page measures the hint. A hint is present only when its
arguments validate as a `trellis_rules_explain` request, for a diff row as for a check
instance.
