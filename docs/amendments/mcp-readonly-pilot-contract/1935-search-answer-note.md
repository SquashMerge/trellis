# Amendment (#1935): a note in every search answer

- **Issue:** [#1935](https://github.com/SquashMerge/trellis/issues/1935)
- **Owner ruling:** every successful `trellis_search` answer carries the fixed sentence; the owner approved the text on 2026-12-25
- **Date:** 2026-12-25
- **Ratification:** ratified by the owner, 2026-12-25
- **Amends:** [`trellis_search` data](1744-trellis-search.md#data)

**`note`.** Every successful `trellis_search` answer's `data` also has `note`, a fixed sentence: the hits are declarations only, and callers come from `trellis_explore` with the hit's `target`, `kind:"symbol"` and `aspects:["callers"]`. It is the same for every `match` and counts toward the response bytes.

`toolVersion` stays **90**, which no release has yet.

*Amended by [#2103: an exact name answers with exact matches only](2103-exact-name-answers.md).*

*Amended by [#2172: `references` of a symbol answers with its `callers` list](2172-references-of-a-symbol.md).*
