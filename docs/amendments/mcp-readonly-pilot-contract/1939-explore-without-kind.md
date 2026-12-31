# Amendment (#1939): Explore finds a declaration without `kind` and without the core

- **Issue:** [#1939](https://github.com/SquashMerge/trellis/issues/1939)
- **Owner ruling:** the owner approved this text on 2026-12-25 ([#1939](https://github.com/SquashMerge/trellis/issues/1939)), including that an app whose build manifest gives it an invalid name, spelled like a lookup key, is left out until the core is published
- **Date:** 2026-12-25
- **Ratification:** ratified by the owner, 2026-12-25
- **Amends:** [#1584 session selection and input](1584-explore.md#session-selection-and-input), [#1744 structure paging and failures](1744-explore-structure.md#paging-and-failures)

Without a `kind`, a target resolves as with `kind:"symbol"`, and so waits for the core only
where that call would, when all of these hold:

- it is a declaration's syntax ID, or a lookup key whose part before the first `::` is an
  indexed document's path;
- it names a declaration, and no indexed file or directory;
- it is not the name of an app or a layer that the rules files author, and does not end with
  `::` and such a layer's name.

*Amended by [#2134: a name during the build](2134-a-name-during-the-build.md), which replaces these conditions and the reason given below them, and covers bare names.*

Besides a declaration, only an authored name can be spelled so: no endpoint is, and no valid
build manifest gives an app such a name. So uniqueness is still never assumed. Every other
target without a `kind` waits as before. The answers once the core is published are unchanged.

The `building` message of a call without `kind` also says that `kind:"symbol"` avoids the wait
if the target is a declaration, unless the call would wait with that kind too.
