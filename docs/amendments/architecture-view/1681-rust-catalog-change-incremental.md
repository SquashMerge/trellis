# Amendment (#1681): a changed Rust catalog builds incrementally when every clean source resolves as before

- **Issue:** [#1681](https://github.com/SquashMerge/trellis/issues/1681)
- **Owner ruling:** none yet. #1681 lists this as option E ("precise invalidation, so an added `use` stays incremental") among the ways to reach the grade p50 of 3 s that #1536 asked for; the owner accepted 4.4 s for now on 2026-12-13 and filed #1681 for the rest.
- **Date:** 2026-12-17
- **Ratification:** proposed, for the owner's ruling
- **Amends:** [One computation per revision (#556)](../../architecture-view.md#one-computation-per-revision-556)

Before this amendment, a native change that changed the Rust catalog digest was a full-build
gate (#1314). An added or removed `use` changes the digest, so an edit that adds an import
rebuilt the whole core, at about three times the cost of a body edit on this checkout.

- **The gate.** When the Rust catalog is the only catalog that differs from the base's, the
  build no longer goes full for it: it takes the incremental path, with the Dirty, Patch and
  reuse sets the other gates give. When the Python, JavaScript/TypeScript or Java catalog
  differs as well, the build goes full as before, and its reason is still
  `RustCatalogChanged`, the first gate in order.
- **What a clean source must prove.** Every source keeps, beside its charge plan, a digest of
  what each of its sites resolved to, in site order: the structural and semantic resolution
  (targets, proof modules, residual reason, external item path, and the re-export or glob
  re-export it proves). A clean source is already resolved again against the fresh catalogs by
  its charge-plan replay. Over a changed Rust catalog, the replay's digest must equal the kept
  one; if any clean or patched source resolves differently, the attempt is an ordinary
  incremental failure and is retried in full, as any other incremental failure is. So a clean
  source's kept references are reused only when its resolution is proved unchanged, and the
  build's Work is the replay's, which is a full build's.
- **Private globs.** A recorded private-glob read (#1315) now also keeps a digest of the names
  it was given, not only their number. A clean source whose glob is given other names fails
  the attempt, as a different number of names already did, and is retried in full.

Everything else is unchanged: the other full-build gates and their order, the reference Work
margin, the verify oracle, and the full retry's preserved success, failure, code and message.
The verify oracle compares each source's resolution digest too.
