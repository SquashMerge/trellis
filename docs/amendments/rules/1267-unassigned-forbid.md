# Amendment (#1267): `unassigned = "forbid"` makes unassigned production files deviations

- **Issue:** [#1267](https://github.com/SquashMerge/trellis/issues/1267)
- **Owner ruling:** `[layer_policy] unassigned = "forbid"` makes each unassigned production file a deviating instance of the reserved rule `$unassigned`, with the file's module as its target and a null destination. A file counts unless its stored file-module role is test, across the whole checkout, not only under app roots. `--path` narrows it as usual. Files in `production = false` layers are assigned, so they don't count. There is no wire change and no `unassignedFiles` array (owner ruling 2026-11-20, item 6, on the Combine rules-language request; recorded on [#1267](https://github.com/SquashMerge/trellis/issues/1267))
- **Date:** 2026-11-20
- **Ratification:** proposed, for ratification under the supervisor's delegation
- **Amends:** [Start with reviewed layers](../../rules.md#start-with-reviewed-layers), [Check and explain data](../../rules.md#check-and-explain-data), [Identity](1373-rules-diff.md#identity), [Ratchet](1266-access-rules.md#ratchet)

`[layer_policy]` gains a third key, `unassigned`, whose value is `"allow"` or `"forbid"`.
Omitting it is `"allow"`: an unassigned file is listed in `unassigned` and fails nothing, as
before. Any other value, including a non-string, is a located `invalid_rules` error of kind
`schema` at the value, as for `peers` and `shared_outbound`.

```toml
[layer_policy]
unassigned = "forbid"
```

**The `$unassigned` instance.** With `"forbid"`, each production file that no layer assigns
is one production instance of the reserved rule `$unassigned`:

- `target` is the file's module identity and `destination` is null;
- `sourceLayer` and `destinationLayer` are null, `constraints` and `unresolved` are empty;
- `status` is `deviates`, `excepted` is false and `referenceCount` is 0;
- its one `evidence` entry is the file module's own `declaration`, as a declaration rule's
  instance carries its declaration.

The file needs no reference, so a file nothing imports and that imports nothing deviates
too. A file is **production** when its stored file-module role is not test
([Production and test evidence](../../rules.md#production-and-test-evidence); the #167
test-convention paths and Decision 0011). A test file is no instance at all, not even in
`testOnly`. There is no new classifier.

**Scope.** Layer assignment is checkout-wide, so every indexed file counts, whether or not
it is under an app root: a file at the checkout root, or at the root of a virtual
workspace, deviates when no layer assigns it. A file in any layer is assigned, whatever the
layer: a hidden layer, and the `production = false` layer of #1268 when it is built. A
source filter (`--path`, MCP `paths`) narrows the reported `$unassigned` instances, and the
counts, to the files it selects, as for every instance; it never narrows layer assignment,
and `unassignedFileCount` stays the checkout-wide number. Per-app counts place the instance
by its file, under the [`bucket` rule](../../rules.md#amendment-783-apps-and-per-app-layers):
a file outside every app root counts under `noApp`.

**A real deviation.** `$unassigned` instances are in `counts.deviates`, so they fail
`trellis rules check`, which exits 1. They page, filter by `status` and point to explain
like any other instance, over MCP and in the browser's detail reads, and they count in the
Architecture summary's deviations. `trellis_rules_explain` selects one by its rule and
target, with no destination. The `rules:v2` shape is unchanged: there is no new field and no
`unassignedFiles` array. The informational `unassigned` list and `unassignedFileCount` are
unchanged and still list test files and external packages.

**Exceptions.** `$unassigned` takes no exception, as `$external` takes none: an
`[[exceptions]]` entry naming it is the existing `unknown exception rule` error. Assign the
file to a layer instead. `$unassigned` is reserved with every `$` rule ID
([#1263](1263-reserve-dollar-prefix.md)).

**Rules diff identity.** A `$unassigned` instance is identified as a `$layers` instance with
no destination ([#1373](1373-rules-diff.md#identity)): its rule, its source
`{language,path}` and a null destination, never its module SID. A file that becomes
unassigned is `new`, and one that gains a layer or is removed is `fixed`; a renamed
unassigned file is fixed under the old path and new under the new one. Its `nextCall`
carries no destination.

**Ratchet.** `tools/rules-ratchet.py` records a deviating `$unassigned` instance in
`deviatingReferencesByRule`, under `$unassigned`, its file's path and the destination JSON
`null`, with 0 references; the record's schema is unchanged. A new one fails as a new
deviating pair and raises `deviatingPairs`; its file is also an unlayered file. It never adds
deviating references and is never lost coverage, since it records none. A pair on one side
only is named in the notice whatever its count, so a gone `$unassigned` pair is named with
`(gone)`.
