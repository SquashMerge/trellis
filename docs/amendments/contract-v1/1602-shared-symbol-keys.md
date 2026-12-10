# Amendment (#1602): a symbol key the producer shares is left out, not the artifact

- **Issue:** [#1602](https://github.com/SquashMerge/trellis/issues/1602)
- **Owner ruling:** owner, 2026-12-08: ratified as written, including `reasons.capturedDiagnostics` as the published per-document reason; follow-ups [#1610](https://github.com/SquashMerge/trellis/issues/1610) (why rust-analyzer gives these keys) and [#1611](https://github.com/SquashMerge/trellis/issues/1611) (restore a key once it becomes unique, by a full re-import if needed)
- **Date:** 2026-12-08
- **Ratification:** Ratified by the owner on 2026-12-08. Text cleared by Prime2 at 25199533 (PR #1609). [#1611](https://github.com/SquashMerge/trellis/issues/1611) will amend the lifetime rule below
- **Amends:** [Records and bindings](../../semantic-evidence/contract-v1.md#records-and-bindings), [Cargo target namespaces](../../semantic-evidence/contract-v1.md#cargo-target-namespaces), [Artifact validity and failure disposition](../../semantic-evidence/contract-v1.md#artifact-validity-and-failure-disposition), [Decision 0002: Cargo target symbol namespaces (#394)](../../semantic-evidence/decisions/0002-publication-rejoin.md#amendment-cargo-target-symbol-namespaces-394-owner-ruling-2026-10-30)

This changes a contract-v1 correctness rule and the #394 owner ruling in Decision 0002, so it
needs the **owner's** ratification; the supervisor's delegation for amendments that follow
prior owner rulings does not cover it.

A symbol key is still unique per namespace in a producer artifact: a target-scoped key within
its Cargo target, a global key across the artifact (target-scoped keys of the same spelling
included), and a local key within its document. What changes is what happens when a producer's
symbol information breaks that rule.

**A shared key.** A key is *shared* when more than one symbol information claim of one
artifact defines it in one namespace, or when the artifact defines its symbol both as a global
key and as any other key. Claims are already deduplicated by content, so two claims of one key
come from two documents, or from one document stating two different symbol informations for
it. A shared key names no one symbol, so the import keeps no row for it:

- None of the shared key's `Symbol` rows is published, from any document that gives it.
- Every document that gives it gets the captured-join diagnostic `duplicate_symbol_key`. Its
  coverage is `partial` with `reasons.capturedDiagnostics`, and its `.diagnostic` follows the
  existing precedence (`unmeasurable_internal_target` when nothing ranks higher).
- Everything else in the artifact imports as before.

**Kinds that conflict prove no kind.** When one document's symbol informations for a symbol
state different SCIP kinds, none of them is the symbol's stated kind. Kind compatibility then
admits none of that symbol's definitions in the document as a target, so no member of the
conflict can make one definition the only target. A use of the key does not resolve to any of
them. A shared key whose informations agree on the kind (the same key given by several
documents) keeps its measured, kind-compatible definitions: a use with one such definition
resolves to it, and a use with several is ambiguous among them, as any key's use is.

<a id="lifetime-across-rejoin"></a>
**Lifetime across rejoin.** The shared set is decided once, over every captured claim of the
artifact, and the same set applies on every side and in every rejoin. A key the original
artifact shared stays left out at every later destination, even when a rejoin leaves only one
of its documents eligible. This keeps Decision 0002's invariant that a rejoin mints no new key
(#567): FULL and the witnessed rejoin both publish the original's rows without that key.
Restoring the key at such a destination would need new validated evidence and an owner
decision; this amendment does not do that.

*Amended by [#1611: a shared symbol key is restored once it becomes unique](1611-restore-unique-shared-keys.md).*

**The per-document reason.** The published, typed per-document reason is
`Coverage.reasons.capturedDiagnostics`, the existing field for a diagnostic of the captured
join. The specific code `duplicate_symbol_key` stays internal to the join, as the other
captured-join diagnostics (`unmeasurable_override_endpoint`, `unmeasurable_external_base`) do.
The import report, `trellis status` and `trellis_workspace_describe` count the flag. Owner
ratification accepts that representation for #1602. A dedicated reason field would be a
separate change to the coverage-reasons shape.

This replaces three rules:

- contract-v1's "two documents of one target giving it, or a global key equal to any
  target-scoped key, still invalidate the artifact (`duplicate semantic symbol key`)";
- the `Symbol.key` row's "conflicting duplicate invalidates artifact" and the matching row of
  the failure disposition table;
- Decision 0002's "a duplicate within one target, or a global key that equals a target-scoped
  key, still rejects the artifact typed".

The publication validator and the batch closure still reject, atomically and typed, any
duplicate key that reaches them. That is now a broken invariant: a producer's own output no
longer causes one.

rust-analyzer gives such keys in real repositories. A package whose module declarations
Trellis cannot follow (for example `mod` inside `cfg_if!`) has no Cargo target, so its
documents keep global keys, and rust-analyzer gives `crate/` once for every one of its targets.
boa's `boa_engine` has a library, four test crates and a bench, so its whole artifact was
rejected.
