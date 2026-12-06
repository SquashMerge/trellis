# Amendment (#1569): a nested app's own rules file

- **Issue:** [#1569](https://github.com/SquashMerge/trellis/issues/1569)
- **Owner ruling:** a nested app may carry its own `.trellis/rules.toml`, which gives it its own layers (several, if it declares them); without one it is its own single layer; Trellis's own nested apps should get rules files (owner ruling 2026-12-06, items 3 and 4; recorded on [#1569](https://github.com/SquashMerge/trellis/issues/1569))
- **Date:** 2026-12-06
- **Ratification:** proposed, for the owner's review with the [design note](../../design/1569-nested-workspace-apps.md), whose open questions 5 and 6 this text answers as recommended; not built
- **Amends:** [One code snapshot, separately identified configuration](../../rules.md#one-code-snapshot-separately-identified-configuration), [Start with reviewed layers](../../rules.md#start-with-reviewed-layers)

A [nested app](1569-nested-workspace-apps.md) is one implicit layer. This amendment lets it
declare its own layers in `<root>/.trellis/rules.toml`, where `<root>` is the nested app's
root. It changes "The one current-file exception is root `.trellis/rules.toml`".

**Which files are read.** The root file is read first, as before, and it alone decides
whether there are rules: without it, check and explain still fail `rules_not_found`. Then,
for each nested app of the effective inventory, `<root>/.trellis/rules.toml` is read once,
live, through the same bounded read as the root file. A missing file leaves the implicit
layer. A file under a nested workspace that the root file absorbs (a hidden layer selects
its manifest, or an authored app shadows it) is not read, and the check says so in
`limitations`. No other `.trellis/rules.toml` below the root is read: not one in a plain
directory, and not one beside a nested `package.json` or `pyproject.toml`.

**What a nested file holds.** `version` and `[layers.<name>]` tables, nothing else. A layer
has `paths` and either `order` or `shared = true`, and may have `display` and
`production`. Any other top-level key, a layer's `app`, `apps` or `external`, and
everything the root file refuses, is a located `invalid_rules` error.

- **Paths are relative to the nested root.** `src/stream.rs` in
  `drivers/pyrefly/.trellis/rules.toml` selects `drivers/pyrefly/src/stream.rs`. The
  [path pattern](../../rules.md#path-patterns) rules are unchanged, so a pattern cannot
  leave the root. Most-specific matching and ambiguity are decided among the nested file's
  own layers.
- **Its layers are the nested app's.** Each is a layer of that app, in an order space of
  its own. A shared layer serves that app only. The root file's `[layer_policy]` applies
  inside it, as it applies inside every app.
- **Names.** A nested layer is reported as `<root>:<name>`, for example
  `drivers/pyrefly:stream`, in every field that carries a layer name. Names need only be
  distinct within their own file.
- **Unassigned files.** With a nested file, the implicit layer is gone. A file under the
  root that no nested layer selects is unassigned, is listed in `unassigned`, and is a
  `$unassigned` instance under `unassigned = "forbid"`.

**What the root file still decides.** Only layer assignment is scoped. The root file's
`[layer_policy]`, `[external_policy]`, `test_features`, `[[specifiers]]`, wrappers,
exceptions by file pair, and rules that select by package or by path glob apply to a
nested app's files as to any file. A root-file rule that names a root-file layer never
matches a nested file, because no nested file is in such a layer.

**Identity.** The descriptor stays
`{path:".trellis/rules.toml",source:"checkout-config",contentHash}`. Its `contentHash`
covers the root file's bytes and, in root order, each nested file read with its root, so an
edit to a nested file changes the hash and every `rulesHash` that carries it. As for the
root file, the code pin does not identify these bytes.

**Errors and bounds.** A located error in a nested file names that file in its `path`.
A file that cannot be read is `read`, and one over the configuration byte bound is
`too_large`; the bound is shared by the root file and every nested file. More than 64
nested files is `too_large` at the root file. The first error wins: the root file, then
the nested files in root order. Evaluation is atomic, as before: one invalid nested file
fails the check with no partial result.

**Wire.** The `RuleDiagnostic` `path` of the MCP output schemas, now the constant
`.trellis/rules.toml`, becomes a bounded string. That changes the catalog text, so
`toolVersion` rises by one. The implementing change amends the MCP contract with the
measured catalog size, which must stay inside the existing budget. No other shape changes.

**Not in this amendment.** Rules edits write the root file only; an edit whose target is
under a nested app's root is refused with a typed error. The proposal prompt and the
browser do not draft or edit nested files.
