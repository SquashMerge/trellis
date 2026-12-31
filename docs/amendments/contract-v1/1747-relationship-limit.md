# Amendment (#1747): relationships per type checker output

- **Issue:** [#1747](https://github.com/SquashMerge/trellis/issues/1747)
- **Owner ruling:** pending; the text below is proposed
- **Date:** 2026-12-31
- **Ratification:** proposed, not ratified yet
- **Amends:** [Per-document wire caps and exclusion (#634)](../../semantic-evidence/contract-v1.md#per-document-wire-caps-634)

One type checker output may hold up to 4,000,000 relationships instead of 20,000, the same number as all facts of an import. The other limits don't change. If an import is over one of the limits for the whole import, it still fails as a whole, with `limit_exceeded` and the name of that limit, and stores nothing. With very many relationships, that is usually `candidate facts` or `unit expansion`, not `relationships`.
