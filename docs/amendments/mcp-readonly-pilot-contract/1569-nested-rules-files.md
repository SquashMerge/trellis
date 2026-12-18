# Amendment (#1569): rules results from a nested app's own rules file

- **Issue:** [#1569](https://github.com/SquashMerge/trellis/issues/1569)
- **Owner ruling:** a nested app may carry its own `.trellis/rules.toml`, which gives it its own layers ([rulings of 2026-12-06](https://github.com/SquashMerge/trellis/issues/1569#issuecomment-7458955068), item 3); a nested rules file may contain whatever a rules file can contain, and its layers are reported as `<root>:<name>` ([answers of 2026-12-06](https://github.com/SquashMerge/trellis/issues/1569#issuecomment-7459462392), items 2, 5 and 6)
- **Date:** 2026-12-06
- **Ratification:** Ratified by the supervisor on 2026-12-17 under the owner's amendment-ratification delegation (2026-11-08). It implements the owner's #1569 rulings of 2026-12-06 (four rulings and six answers) and the 2026-12-17 ruling that a nested app's own file applies with no root file, following the merged design note (#1580). Prime's source review cleared slice 4 (issuecomment-7828628431). Later slices (5–7) amend this text in their own PRs.
- **Amends:** [Architecture references and reviewed rules (#129)](../../mcp-readonly-pilot-contract.md#architecture-references-and-reviewed-rules-129), [#1376: `trellis_rules_for`](1376-rules-for.md#the-tool)

`toolVersion` is **71** (previously 70). Two output shapes change; every input and every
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
  sentence: nested apps' rules apply.

A `patch` of `trellis_rules_diff` that touches a nested app's rules file, alone or with
source hunks, is `invalid_request: proposal_unsupported`; its shape is unchanged.

## Sizes

Measured as compact JSON and as code-mode discovery (`search({namespace:"trellis"})`, the
#1673 measure) against the catalog at this change's base (`b597d32f`), and composed on main
at `58f1b612`:

- the opt-in full catalog grows from 261,798 to 262,348 bytes (+550); its `tools/list`
  frames stay under the 507,904-byte headroom line of [#1725](1725-catalog-cap.md);
- the default catalog grows from 25,150 to 25,294 bytes (+144, the description sentences),
  under its 65,536-byte frame budget ([#1590](1590-small-output-schemas.md));
- default discovery grows from 15,566 to 15,710 bytes at the base (pin 15,872), and from
  18,845 to 18,989 composed on `58f1b612` (pin 19,101). With the shorter sentence it is
  18,973 on this branch merged with main `7c37c7dd` (main alone 18,869), and 19,069 composed
  with #1737 at `4f642306` (pin 19,101); Explore discovery is unchanged (1,189 at the base,
  1,302 composed).
