# Amendment (#1475): the ratchet counts calls not judged

- **Issue:** [#1475](https://github.com/SquashMerge/trellis/issues/1475), [#1266](https://github.com/SquashMerge/trellis/issues/1266)
- **Owner ruling:** the ratchet change belongs to the owner's #1266 rulings (2026-12-01, "the ratchet change inside this issue"); on 2026-12-01 the supervisor ruled OQ-F of the #1266 design within them: the ratchet records each `within` pair's source's unproven-call count, and a rise is lost coverage, as #1140 does for unknown references (recorded on [#1475](https://github.com/SquashMerge/trellis/issues/1475))
- **Date:** 2026-12-01
- **Ratification:** Ratified by the supervisor on 2026-12-02 under the owner's amendment-ratification delegation (2026-11-08); it implements the supervisor's OQ-F decision within the owner's #1266 rulings (2026-12-01), with the figure CLI-only.
- **Amends:** [Ratchet](1266-access-rules.md#ratchet), [CLI JSON](../../rules.md#cli-json)

A call that a `within = "forbid_calls"` access rule judged drops out of its pair when it
becomes not judged, for example when its binding goes stale. It does not become an unknown
reference, so the per-pair lost-coverage rule of #1140 could not see it, and the pair read
as fixed.

**CLI JSON.** The `trellis rules check --format json` payload has one more field beside
`limitations`:

```text
unjudgedCalls:[{target:Identity,calls:UInt}]
```

Each entry is a source module that a check's source filter selects and the number of its
production calls a `within` rule did not judge, counted as the access limitation counts
them: once per reference edge, however many `within` rules match it. Only sources with at
least one such call are listed, in identity order, and the sum of `calls` is the
limitation's call count. Without access rules the array is empty. The limitation's text is
unchanged. The MCP tools leave the field out: `trellis_rules_check` and
`trellis_rules_explain` answer the `rules:v2` shape of
[Check and explain data](../../rules.md#check-and-explain-data) unchanged, so the catalog
and `toolVersion` do not change.

**Ratchet.** `tools/rules-ratchet.py` writes record schema version 8, which adds
`unjudgedCallsBySource`: for the source file of each recorded deviating or excepted pair of
a `within` rule (a row of a rule other than `$layers` whose source and destination layers
are one layer), the calls not judged from that file, by path. A version 7 record is
refused; `--update` rewrites it.

A recorded pair of a rule other than `$layers` that has fewer references than recorded, or
is gone, while its source file has more calls not judged than the record has for it, is
lost coverage, as when the file has more unknown references. The failure line names the
pair and each figure that rose. `--update` refuses such a measurement unless
`--accept-unknown-rise` is given. A change in calls not judged with no fall in a pair is a
notice. A `$layers` pair is never lost coverage by this figure. Like the unknown
references, it compares counts and does not prove it is the same call.
