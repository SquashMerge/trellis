# Amendment (#1747): relationships per type checker output

- **Issue:** [#1747](https://github.com/SquashMerge/trellis/issues/1747)
- **Owner ruling:** "yes to both" to this text and the one of [#2116](https://github.com/SquashMerge/trellis/issues/2116) (owner, 2026-12-31)
- **Date:** 2026-12-31
- **Ratification:** ratified under the owner's ruling above
- **Amends:** [Per-document wire caps and exclusion (#634)](../../semantic-evidence/contract-v1.md#per-document-wire-caps-634)

One type checker output may hold up to 4,000,000 relationships instead of 20,000, but a single symbol still at most 20,000. The other limits don't change, among them 4,000,000 facts from the files of one import, where each relationship counts too (`candidate facts`), and 1 GiB of memory, which every single file has to fit into (`unit expansion`). Above one of these three totals, the whole import fails with `limit_exceeded` and the name of the limit, and stores nothing; for relationships in files, it is usually one of the last two. If a single symbol has too many, only its file is left out (#634), or the whole import fails if the symbol belongs to no file.
