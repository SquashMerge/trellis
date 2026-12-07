# Amendment (#1268): `production = false` layers and `$non_production`

- **Issue:** [#1268](https://github.com/SquashMerge/trellis/issues/1268), [#1266](https://github.com/SquashMerge/trellis/issues/1266)
- **Owner ruling:** F4a roles, option A: `$non_production` doesn't evaluate sources that are themselves in a `production = false` layer, with no role change and no Decision 0011 amendment. #783 ruling 4 governs `$layers` order only, so `$non_production` may deviate on a cross-app pair while `$layers` stays `unknown` with `cross_app`. `production = false` is a short key on the access-rule machinery (owner rulings 2026-11-20, items 1 and 2, on the Combine rules-language request; recorded on [#1268](https://github.com/SquashMerge/trellis/issues/1268))
- **Date:** 2026-11-20
- **Ratification:** Ratified by the supervisor on 2026-12-02 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's 2026-11-20 ruling items 1–2 on #1268 (option A) and the supervisor's acceptance of file-pair exceptions, the access-rule limitation line and path-only scope.
- **Amends:** [Start with reviewed layers](../../rules.md#start-with-reviewed-layers), [Layer display hint](../../rules.md#layer-display-hint), [Amendment (#783): apps and per-app layers](../../rules.md#amendment-783-apps-and-per-app-layers), [Reviewed exceptions, not count baselines](../../rules.md#reviewed-exceptions-not-count-baselines)

`display = "hidden"` is presentation only. `production = false` is policy: no production site
in **any** app may reach a native module of that layer.

```toml
[layers.spike]
app = "combined"
display = "hidden"
production = false
order = 0
paths = ["spike/**"]
```

**The key.** `production` is an optional boolean on a layer, default `true`. Each of these is
a located `invalid_rules` `schema` error:

- a value that is not a boolean;
- `production = false` on a shared layer (`shared = true`);
- `production = false` on a layer with no `paths`, only `external` selectors.

It combines freely with `order`, `app` and `display`; `display = "hidden"` is not implied, and
`production = false` does not hide a layer. On a layer with both `paths` and `external`, it
governs the native modules the paths assign, not the layer's external packages.

**The reserved rule `$non_production`.** When at least one layer has `production = false`,
the rules file has one more [access rule](1266-access-rules.md), with the reserved ID
`$non_production`. It selects every `production = false` layer, as `{layer}` selectors do,
and allows no production source. So each observed reference edge whose destination is a
native module of such a layer, and whose source is not in a `production = false` layer, is
one instance of `$non_production`, and its status is `deviates`. Its `target` is the source
module and its `destination` the module, with the pair's evidence, `referenceCount`,
`kindCounts` and layer fields, as for any access rule. A source with no layer is evaluated
and deviates. A directory import is the index module the native resolver resolves it to.

**Sources in a `production = false` layer are not evaluated** (option A). A reference from
such a layer, into its own layer or into another `production = false` layer, is no
`$non_production` instance. File roles don't change: there is no read-time path classifier
and no [Decision 0011](../../semantic-evidence/decisions/0011-test-production-declaration-role.md)
amendment. A spike's own outgoing references are still checked by `$layers`, `$external` and
every access rule.

Everything else is as for access rules:

- An unresolved reference has no proved destination and is no instance; it stays the
  `$layers` unknown instance, and it counts in the access rules' one limitation, which is
  reported whenever `$non_production` exists.
- Test-only edges are reported in `testOnly` with `test_only` and never fail the check.
- It uses no order, so it judges edges within one app and across apps. Per-app counts place
  an instance under its source's app.
- It is reported **in addition to** `$layers` and `$external`; no rule overrides another.
  `$layers` verdicts are unchanged: the cross-app pair stays `unknown` with `cross_app` (or
  follows `may_use`), and `$non_production` deviates beside it.

<a id="ruling-4-scope"></a>
**#783 ruling 4 governs `$layers` order only** (owner, 2026-11-20). A reference between
apps is not a `$layers` deviation, but an access rule, `$non_production` included, may
deviate on a cross-app pair. There is no `--fail-on`: production-to-production cross-app
pairs stay `unknown` under `$layers`.

<a id="exceptions"></a>
*Amended by [#1569: a nested app's own rules file](1569-nested-rules-files.md): a `$non_production` exception for a pair that leaves the layer's file's root is written in the root rules file. (Proposed.)*

**Exceptions.** An `[[exceptions]]` entry may name `$non_production` with the access-rule
file-pair form: `target` and `destination` are each exactly `{language,path}`. Without a
`production = false` layer, there is no such rule and the entry is an unknown exception rule.

**Unassigned files.** A `production = false` layer is a layer: its files are assigned, so
they are never in `unassigned`, and never `$unassigned` instances (#1267).

**Rules diff and ratchet.** `$non_production` is a rule other than `$layers`. Its rules-diff
identity is its rule, source `{language,path}` and portable destination
([#1373](1373-rules-diff.md#identity)), and `tools/rules-ratchet.py` keys its pairs by rule,
source path and destination JSON ([ratchet](1266-access-rules.md#ratchet)). It has no
`within`, so it adds nothing to `unjudgedCalls` and none of its pairs is a `within` pair for
[#1475](1475-ratchet-unjudged-calls.md): a pair whose reference becomes unresolved is
already lost coverage through its source file's unknown references.

The `rules:v2` shape, the MCP tools and `toolVersion` are unchanged: `$non_production`
instances are ordinary access-rule instances, which check and explain already report and
filter.
