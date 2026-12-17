# Amendment (#1569): rules results from a nested app's own rules file

- **Issue:** [#1569](https://github.com/SquashMerge/trellis/issues/1569)
- **Owner ruling:** a nested app may carry its own `.trellis/rules.toml`, which gives it its own layers ([rulings of 2026-12-06](https://github.com/SquashMerge/trellis/issues/1569#issuecomment-7458955068), item 3); a nested rules file may contain whatever a rules file can contain, and its layers are reported as `<root>:<name>` ([answers of 2026-12-06](https://github.com/SquashMerge/trellis/issues/1569#issuecomment-7459462392), items 2, 5 and 6)
- **Date:** 2026-12-06
- **Ratification:** proposed, with the [nested rules files amendment](../rules/1569-nested-rules-files.md) it carries to the wire; built in #1569's slice 4
- **Amends:** [Architecture references and reviewed rules (#129)](../../mcp-readonly-pilot-contract.md#architecture-references-and-reviewed-rules-129), [#1376: `trellis_rules_for`](1376-rules-for.md#the-tool)

`toolVersion` is **70** (previously 69). Two output shapes change; every input and every
other schema is unchanged.

## The shapes

- **`RuleDiagnostic.path`.** In the output schemas of `trellis_rules_check`,
  `trellis_rules_explain`, `trellis_rules_for` and `trellis_rules_diff`, `path` is the
  schema's `Path`, not the constant `.trellis/rules.toml`: a located error names the rules
  file it is in, the root file or a nested app's `<root>/.trellis/rules.toml`.
- **`trellis_rules_for`.** Each `Governance` (each asked path) gains the required `scope`:
  null for a path the root rules file governs, else
  `{root, rulesFile, layerPolicy, denied}`: the nested app's root, its rules file's path
  (null when it has none and the path is in its implicit layer), that file's
  `[layer_policy]` and its denied packages (empty until a nested file may deny one). The
  top-level `rulesFile`, `layerPolicy` and `denied` stay the root file's. `layerPolicy` is
  one shared `LayerPolicy` definition. `rulesForVersion` is `rules-for:v2`.
- **Values, not shapes.** A nested file's layers and authored apps are reported as
  `<root>:<name>` in the fields that already carry layer and app names (`sourceLayer`,
  `destinationLayer`, `apps[].name`, `Governance.layer`, `references[].layers`, the `app`
  argument). `rulesFile.contentHash` covers the root file and every nested file read, so an
  edit of a nested file alone changes it and every `rulesHash` that carries it.
- **Descriptions.** The descriptions of check, explain, `rules for` and diff each add one
  sentence: a nested app's own rules file governs its files, and its names read
  `<root>:<name>`.

A `patch` of `trellis_rules_diff` that touches a nested app's rules file, alone or with
source hunks, is `invalid_request: proposal_unsupported`; its shape is unchanged.

## Sizes

Measured as compact JSON against the catalog at this change's base:

- the opt-in full catalog (`--tools all --full-output-schemas`) shrinks from 262,798 to
  262,528 bytes (−270): the four `RuleDiagnostic.path` references and the shared
  `LayerPolicy` outweigh `scope` and the four description sentences. Its `tools/list` frames
  stay under the 507,904-byte headroom line of [#1725](1725-catalog-cap.md);
- the default catalog grows from 25,150 to 25,474 bytes (+324, the description sentences),
  and its frame stays under its 65,536-byte budget ([#1590](1590-small-output-schemas.md)).
