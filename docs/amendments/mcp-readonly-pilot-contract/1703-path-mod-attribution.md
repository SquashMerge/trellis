# Amendment (#1703): group a `#[path]` module site under its `mod` declaration

- **Issue:** [#1703](https://github.com/SquashMerge/trellis/issues/1703)
- **Owner ruling:** the owner ruled in [#1703](https://github.com/SquashMerge/trellis/issues/1703) on 2026-12-14 that grouped explain attributes a Rust `#[path]` module site to its `mod` declaration, consistently with the evidence `owner`
- **Date:** 2026-12-14
- **Ratification:** Ratified by the supervisor on 2026-12-15 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's #1703 ruling (2026-12-14), grouping a Rust `#[path]` module site under its `mod` declaration consistently with the evidence `owner`, with the attribute's published range and lines unchanged, as confirmed in the supervisor's and Prime's source reviews.
- **Amends:** [Group explanation references by declaration (#990)](990-explain-group-by-declaration.md#group-explanation-references-by-declaration)

`toolVersion` is **67** (previously 66, #1674 by #1693). The catalog text and schemas
are otherwise unchanged; the bump marks the changed grouped output.

A Rust `#[path = "…"] mod x;` declaration publishes one module site whose evidence
`range` and `lines` are the `#[path]` attribute's, while its `owner` and role are those
of the `mod x;` item the attribute is on (#1271). The `mod` item does not enclose the
attribute, so grouping by the published range put the site in its document's
`attribution:"file"` bucket ([#1695](https://github.com/SquashMerge/trellis/pull/1695)).

With `groupBy:"declaration"`, such a site is now owned by the `mod` item's range: the
nearest eligible declaration enclosing the `mod x;` item, which is the `mod x;`
declaration itself when it is eligible (it is indexed as a namespace, eligible when its
ancestors are all file modules or namespaces). The site's group then agrees with its
evidence `owner`. Its published `range` and `lines` stay the attribute's. Every other
site is owned by its published range, as before.

This refines the ownership rule of [#1621](1621-nearest-eligible-owner.md), "the
smallest byte range that contains the evidence site", for this one kind of site. Work
charging is unchanged: grouped explain still charges each site the one owner lookup that
found its group, here the lookup of the `mod` item's range that also finds its evidence
owner. Preparing the site no longer makes a second lookup of the attribute's range.
