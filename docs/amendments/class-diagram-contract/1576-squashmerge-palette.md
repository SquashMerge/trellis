# Amendment (#1576): class diagrams keep the SquashMerge palette

- **Issue:** [#1576](https://github.com/SquashMerge/trellis/issues/1576)
- **Owner ruling:** update the diagram contracts to the palette in use, the SquashMerge colours (owner ruling 2026-12-06, recorded on [#1576](https://github.com/SquashMerge/trellis/issues/1576))
- **Date:** 2026-12-06
- **Ratification:** Ratified by the supervisor on 2026-12-06 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's 2026-12-06 palette ruling (update the docs to the palette in use, the SquashMerge colours), recorded on [#1576](https://github.com/SquashMerge/trellis/issues/1576).
- **Amends:** [Class diagram slice](../../class-diagram-contract.md#class-diagram-slice)

The frontend rule "Maintain charcoal/flame-orange, local fonts, 13px labels, no invented
cardinalities" now reads:

> Maintain the SquashMerge brand palette, local fonts, 13px labels, no invented
> cardinalities.

Only the palette changes. Local fonts, 13px labels and the ban on invented cardinalities
stand as written.

The palette is the one in [DESIGN.md § Visual tokens](../../../DESIGN.md#visual-tokens),
defined once as the `--sm-*` custom properties in `web/style.css`. DESIGN.md holds the
values; a later change to a value there needs no new amendment here. The app has one
theme, dark. The class diagram takes its colours from those tokens and adds none of its
own:

| Diagram role | Token | Value today |
|---|---|---|
| Canvas | ink | `#0B0C10` |
| Class card fill | raised | `#1D1E2A` |
| Relationship ledger and chooser background | surface | `#14151D` |
| Class names and plain member text | white | `#F7F7FB` |
| Annotations such as «java» and secondary text, inside and outside the cards | muted | `#B8BAC8` |
| Card borders and member dividers | control | `#777A8E` |
| Member links at rest; the card's hover and keyboard focus strokes | lavender | `#ABA5FF` |
| Focus class outline | purple | `#7770DC` |
| Notices | gold | `#FFC20A` |

A hovered or focused member link in the drawing turns white and underlined.

The diagram draws no relationship lines today. A ledger under the cards says that the
declarations are shown without relationships.

The contract's rule that syntax candidates are distinguished by dashed edges and labels,
not by hue, stands for any relationship that is drawn.

This supersedes only the words "charcoal/flame-orange" in the rule that links here.
