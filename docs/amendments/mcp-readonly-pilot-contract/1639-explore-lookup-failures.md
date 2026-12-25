# Amendment (#1639): actionable Explore lookup failures

- **Issue:** [#1639](https://github.com/SquashMerge/trellis/issues/1639)
- **Owner ruling:** The owner approved building [#1639](https://github.com/SquashMerge/trellis/issues/1639) on 2026-12-10: make lookup failures actionable without changing literal resolution.
- **Date:** 2026-12-10
- **Ratification:** Ratified by the supervisor on 2026-12-12 under the owner's amendment-ratification delegation (2026-11-08): it records the owner's 2026-12-10 approval to build #1639. Text cleared by Prime at 77cf8153 (PR #1646)
- **Amends:** [#1584 session selection and input](1584-explore.md#session-selection-and-input), [#1584 closed output and rows](1584-explore.md#closed-output-and-rows)

## Lookup failures

Exact resolution and cardinality are unchanged. In particular, a supported indexed
target can share a spelling with a rule or MCP tool. Explore classifies an unsupported
spelling only after exact resolution for the requested kinds finds no target. Validation,
admission, index availability and basis failures retain their usual behavior.

- A genuine lookup miss returns `not_found` with `error.acceptedKinds` in Explore's
  kind order, `error.attemptedKind` only when `kind` was supplied, and
  `error.candidates` (possibly empty). These are failure fields, with no success `data`.
  `not_found` from a later evidence read does not carry lookup guidance.

  *Proposed amendment [#1744: explicit workspace misses suggest the workspace selector](1744-explore-workspace-target.md#resolution-and-admission).*

  *Amended by [#1744: a valid path is also a file candidate](1744-explore-parity.md#prospective-files).*
- Candidates are at most five distinct `{kind,target}` pairs. Use the pair verbatim
  as Explore input with `schemaVersion:1` at the same index and configuration. A symbol
  target is its syntax ID, a file target is its indexed relative path, and a layer
  target is its authored name. Candidates can span kinds even when a kind was attempted.
  They do not resolve the miss, and `paths`, `limit`, and `offset` do not filter or page them.

  *Amended by [#1702: labelled lookup candidates](1702-labelled-lookup-candidates.md#candidate-labels): a symbol candidate also carries its stable key as `label`, and a file-qualified key missing only its type offers that member first.*
- Suggestions are best-effort over the admitted names only. Symbol probes use the
  standalone find index's name matches only, with at most 32 hits per distinct probe:
  the literal's leaf after the last `::` and trigrams from both halves and both ends,
  when the leaf can be represented by the trigram index. File and layer similarity
  considers the entire admitted inventories, skipping names outside the edit-length
  window before computing distance. Files compare the path for slash-containing
  literals and the basename otherwise; symbols and layers compare the leaf. Ranking uses
  ASCII-folded optimal string alignment distance (including adjacent transpositions),
  allowing one edit per three query characters, with a minimum of one and maximum of
  three. Ties use kind and target in byte order. Literals, compared names, or
  candidate selectors over 256 UTF-8 bytes are excluded from suggestions. Only
  the top five become wire objects; no suggestion reads or scans source files.
- `unsupported_target` is non-retryable. Built-in and captured authored rule names
  report `error.tool:"trellis_rules_explain"` with guidance to supply the rule and
  instance target. The rules config path `.trellis/rules.toml` (also with `./`) reports
  `error.tool:"trellis_rules_check"`. These tools are available in a default or all tool
  session. Known MCP tool names point callers to a session that lists the tool.
  Indexed directories retain their canonical selectors. A trailing-slash spelling
  of an indexed directory reports `error.alternative:{kind:"directory",target}` with
  that canonical selector. An unknown directory remains a lookup miss.

  *Amended by [#1744: usage text for Explore, search and show](1744-usage-text.md): a removed tool's name is answered with the tools that replace it.*

*Proposed amendment [#1705: Explore answers rules and rule instances](1705-explore-rule-targets.md#lookup-failures) routes rule names to rule targets and drops `error.tool`.*

The full Explore schema extends the shared failure envelope with these fields and
`unsupported_target`. The advertised Explore envelope remains loose and unchanged in
shape. `toolVersion` is **60**; the default and all tool sets and their entry order
are unchanged.
