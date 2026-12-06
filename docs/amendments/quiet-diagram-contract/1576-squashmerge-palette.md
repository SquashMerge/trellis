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
| Sequence actor boxes and control-frame headers; class card fill | raised | `#1D1E2A` |
| Sequence note fill | surface | `#14151D` |
| Actor, note and message labels; class names and plain member text | white | `#F7F7FB` |
| Control-frame labels, class annotations and secondary text | muted | `#B8BAC8` |
| Sequence message arrows; class card borders and dividers | control | `#777A8E` |
| Sequence lifelines and the borders of actors, notes and control frames | line | `#343644` |
| Member links at rest, a hovered or selected message label, hover and focus strokes, the keyboard focus outline | lavender | `#ABA5FF` |
| A selected note (purple fill, ink text); the focus class outline | purple | `#7770DC` |
| Warning count and notices | gold | `#FFC20A` |

This supersedes only the words "charcoal/flameorange" in the rule that links here.
