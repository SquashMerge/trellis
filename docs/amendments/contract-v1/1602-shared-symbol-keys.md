# Amendment (#1602): a symbol key the producer shares is left out, not the artifact

- **Issue:** [#1602](https://github.com/SquashMerge/trellis/issues/1602)
- **Owner ruling:** none yet. The issue asks that one duplicate key in a producer's output no longer reject the whole artifact, and that only the colliding symbols be rejected, with a typed per-document reason.
- **Date:** 2026-12-08
- **Ratification:** proposed, for ratification under the supervisor's delegation
- **Amends:** [Records and bindings](../../semantic-evidence/contract-v1.md#records-and-bindings), [Cargo target namespaces](../../semantic-evidence/contract-v1.md#cargo-target-namespaces), [Artifact validity and failure disposition](../../semantic-evidence/contract-v1.md#artifact-validity-and-failure-disposition)

A symbol key is still unique per namespace in a producer artifact: a target-scoped key within
its Cargo target, a global key across the artifact (target-scoped keys of the same spelling
included), and a local key within its document. What changes is what happens when a producer's
symbol information does not keep that rule.

**A shared key.** A key is *shared* when more than one symbol information claim of one
artifact defines it in one namespace, or when the artifact defines its symbol both as a global
key and as any other key. Claims are already deduplicated by content, so two claims of one
key come from two documents, or from one document stating two different symbol informations
for it. A shared key names no one symbol, so the import keeps no row for it:

- None of the shared key's `Symbol` rows is published, from any document that gives it.
- Every document that gives it gets the captured-join diagnostic `duplicate_symbol_key`. Its
  coverage is `partial` with `reasons.capturedDiagnostics`, and its `.diagnostic` follows the
  existing precedence (`unmeasurable_internal_target` when nothing ranks higher).
- Everything else in the artifact imports as before. That includes the definitions, bindings,
  references and calls that name the shared key. A use of it resolves through its measured
  definitions, as any key's use does; with more than one definition it stays ambiguous.

The staged batch join and the in-memory join apply the same rule over the same claim set of
each side: the captured side counts every claim, and the destination side counts the claims of
its eligible documents, as presence does.

This replaces the rule that two documents of one target giving a key, or a global key equal to
a target-scoped key, invalidate the artifact (`duplicate semantic symbol key`), and the
`Symbol.key` row's "conflicting duplicate invalidates artifact". The publication validator and
the batch closure still reject any duplicate key that reaches them, atomically and typed, as a
broken invariant. A producer's own output no longer causes one.

rust-analyzer gives such keys in real repositories. A package whose module declarations
Trellis cannot follow (for example `mod` inside `cfg_if!`) has no Cargo target, so its
documents keep global keys, and rust-analyzer gives `crate/` once for every one of its targets.
boa's `boa_engine` has a library, four test crates and a bench, so its whole artifact was
rejected.
