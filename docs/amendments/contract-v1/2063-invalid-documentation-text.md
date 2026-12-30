# Amendment (#2063): invalid documentation text

- **Issue:** [#2063](https://github.com/SquashMerge/trellis/issues/2063)
- **Owner ruling:** "yes" to this text (owner, 2026-12-29)
- **Date:** 2026-12-29
- **Ratification:** ratified under the owner's ruling above
- **Amends:** [Conventions and shared types](../../semantic-evidence/contract-v1.md#conventions-and-shared-types), [Batch admission (#61)](../../semantic-evidence/contract-v1.md#batch-admission-61-amendment-owner-ruling-2026-10-26)

> **Invalid documentation text (#2063).** A producer can write documentation text that isn't valid UTF-8. For example, scip-typescript does so for a string with half of a surrogate pair, such as `'hello\uDE75'`. This no longer invalidates the artifact. Trellis replaces the invalid parts in its working copy with a replacement character and imports the rest as if the text were valid.
>
> This applies only to SCIP's two documentation fields: `documentation` of a symbol and `override_documentation` of an occurrence. Trellis doesn't use either of them in a fact, a fact digest or an answer. In every other field, such as a symbol name, a display name, a signature or a path, invalid text still rejects the whole artifact. The stored artifact, its hash, the decoder version and all limits stay the same. Trellis reproduces the same envelopes from the stored bytes, because it makes the same replacement each time it decodes them.
>
> If Trellis has to rewrite a project's output to combine several projects into one artifact, as for a nested Cargo workspace, the rewritten part contains the replaced text. The stored artifact and its hash are then those of the combined artifact.
