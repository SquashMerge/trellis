# Amendment (#1705): Explore answers rules and rule instances

- **Issue:** [#1705](https://github.com/SquashMerge/trellis/issues/1705)
- **Owner ruling:** The issue asks that an Explore-only session answer a rule-instance target itself, because Explore-only sessions are meant to be self-sufficient ([#1584](https://github.com/SquashMerge/trellis/issues/1584)). The supervisor approved the design on 2026-12-14.
- **Date:** 2026-12-14
- **Ratification:** proposed, for ratification under the supervisor's delegation
- **Amends:** [#1584 session selection and input](1584-explore.md#session-selection-and-input), [#1584 applicability and defaults](1584-explore.md#applicability-and-defaults), [#1639 lookup failures](1639-explore-lookup-failures.md#lookup-failures)

## Rule targets

An Explore connection lists only `trellis_explore`, so Explore no longer points at
`trellis_rules_check` or `trellis_rules_explain`. It answers rules itself.

- **Input.** Kind order becomes `symbol,file,directory,endpoint,layer,app,rule`. The
  input adds an optional `instance` object. The advertised schema gives it only
  `type:"object"`. The server accepts exactly `{target:Identity,destination?:Destination}`,
  with the identity and destination `trellis_rules_explain` validates. `instance` requires
  `kind` to be `rule` or absent, and it requires a rule `target` of 1 to 256 bytes. A
  malformed `instance` is `invalid_request`. A rules row's `nextCall` gives the whole
  call, so callers don't compose `instance` by hand.

  *Proposed amendment [#1744: append workspace to kind order](1744-explore-workspace-target.md#resolution-and-admission).*

  *Amended by [#1744: `instance` also selects an endpoint](1744-explore-parity.md#endpoint-instance).*
- **Resolution.** Resolution of the other kinds is unchanged. A literal is a rule target
  in three cases:
  - `instance` is present;
  - `kind` is `rule` and the literal is a built-in rule name (`$layers`, `$external`,
    `$non_production`, `$unassigned`, `$declarations`) or an authored rule's `id`;
  - `kind` is absent, no other kind resolves, and the literal is such a name.

  A layer, an app or a symbol that shares a rule's name therefore still resolves as
  itself unless `kind:"rule"` is given. Any other literal with `kind:"rule"` is a
  lookup miss.
- **Identity.** `Candidate.kind` is `rule`, `path` is `.trellis/rules.toml`, and
  `lookupKey` is the rule name. The closed identity is
  `{rule:string,configuration:ConfigDescriptor|null}`, plus `instance` as given, when
  one was given.
- **Applicability.** A rule answers only `rules`, which is also its default. Every other
  aspect is omitted as `not_applicable`.
- **A rule without an instance.** Its `rules` section holds the checker's rows for that
  rule over the selected `paths` sources. These are the `rule_instance` and
  `rule_test_only` rows whose `rule` is the target, chosen before counters, sampling and
  paging, as an endpoint target's rows are. The rows also carry the whole check's
  `rule_unassigned` and `rule_external_package` support rows. Each instance keeps one
  evidence entry and the same verdict, counts and evidence that `trellis_rules_check`
  gives that instance. `limit` counts instances per page, as for any rules section.
- **A rule instance.** Its `rules` section is the explain operation's evaluation and
  projection for `{rule:target,target:instance.target,destination?:instance.destination,
  limit?}`, as `trellis_rules_explain` evaluates it. It follows #1584's single-capture,
  published-only admission like every other Explore route. The attempt's one captured
  rules file and the owner-published core that matches it are evaluated. Nothing reloads
  the file or computes or requests a core. Without that core the call answers `building`.
  Its
  `rule_instance` and `rule_test_only` rows keep explain's evidence sample (`limit`, 1–50,
  default 5) and its `omittedEvidence`, unknowns and exceptions. Its unassigned and
  external-package rows are the ones explain keeps. Here `limit` is the evidence sample,
  not a page size. The section pages its rows with `offset` at up to 20 instances. `paths`
  does not apply, as explain has no source filter. An instance that does not exist is
  `not_found`, as explain answers it. A malformed endpoint or external destination is
  `invalid_request`.
  *Amended by [#1903: `groupBy` in `instance` sums references by declaration](1903-explore-homes.md#sums-by-declaration).*

  *Amended by [#2182: Explore asks for the architecture build it needs](2182-explore-asks-for-the-build.md).*

- **`nextCall`.** In every Explore rules section, a row's `nextCall` is
  `{tool:"trellis_explore",arguments:{schemaVersion:1,target:rule,kind:"rule",
  instance:{target,destination?},limit,workspace?,expectedBasis?}}`. Its fields are the
  ones the `trellis_rules_explain` hint would have carried, under the same conditions.
  An explained row has no `nextCall`.

  *Proposed amendment [#1744: profile-safe hints and guidance](1744-explore-profile-text.md#rule-hints).*
- **Governance limitations.** A `governance` row keeps the `trellis_rules_for`
  limitations, except where they defer to `trellis_rules_check`. There they defer to
  Explore targets: an unknown app is reported by a rule, layer or app target, and
  dependency declaration placement is left to the `$declarations` rule target.

## Lookup failures

This section supersedes the rule and rules-file guidance of
[#1639](1639-explore-lookup-failures.md#lookup-failures):

- Built-in and authored rule names now resolve as rule targets. A rule name reaches
  `unsupported_target` only when another `kind` was given. It then reports
  `error.alternative:{kind:"rule",target}`.
- The rules file path `.trellis/rules.toml` (also with `./`) points to rule, layer and app
  targets. No failure carries `error.tool`, and no guidance names a tool other than
  `trellis_explore`.
- Suggestions also consider the built-in and authored rule names. A rule is compared
  whole, with the same edit window, and becomes the candidate `{kind:"rule",target}`.
  `Candidate` selector kinds are `symbol,file,layer,rule`.

  *Proposed amendment [#1744: workspace lookup failures](1744-explore-workspace-target.md#resolution-and-admission).*

`toolVersion` is **69**. The default and all tool sets and their entry order are
unchanged.
