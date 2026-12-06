# Amendment (#1576): quiet diagrams keep the SquashMerge palette

- **Issue:** [#1576](https://github.com/SquashMerge/trellis/issues/1576)
- **Owner ruling:** update the diagram contracts to the palette in use, the SquashMerge colours (owner ruling 2026-12-06, recorded on [#1576](https://github.com/SquashMerge/trellis/issues/1576))
- **Date:** 2026-12-06
- **Ratification:** Ratified by the supervisor on 2026-12-06 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's 2026-12-06 palette ruling (update the docs to the palette in use, the SquashMerge colours), recorded on [#1576](https://github.com/SquashMerge/trellis/issues/1576).
- **Amends:** [Quieter diagram defaults](../../quiet-diagram-contract.md#quieter-diagram-defaults)

The rule "Keep charcoal/flameorange/localfont theme, 13px+ primarylabels, contained mobile
scrolling" now reads:

> Keep the SquashMerge brand palette and locally served fonts, 13px+ primary labels and
> contained mobile scrolling.

Only the palette changes. Local fonts, the 13px label floor and contained mobile scrolling
stand as written.

The palette is the one in [DESIGN.md § Visual tokens](../../../DESIGN.md#visual-tokens),
defined once as the `--sm-*` custom properties in `web/style.css`. DESIGN.md holds the
values; a later change to a value there needs no new amendment here. The app has one
theme, dark. Sequence and class diagrams take their colours from those tokens and add
none of their own:

| Diagram role | Token | Value today |
|---|---|---|
| Canvas | ink | `#0B0C10` |
| Node, actor and note fill | raised | `#1D1E2A` |
| Alternate fill | surface | `#14151D` |
| Primary text | white | `#F7F7FB` |
| Secondary text | muted | `#B8BAC8` |
| Lifelines, arrows, class card borders | control | `#777A8E` |
| Sequence box borders | line | `#343644` |
| Links, hover and keyboard focus | lavender | `#ABA5FF` |
| Selection (fill with ink text, or a 2px stroke) | purple | `#7770DC` |
| Caution notices | gold | `#FFC20A` |

This supersedes only the words "charcoal/flameorange" in the rule that links here.
