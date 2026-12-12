# Amendment (#1584): actionable Explore lookup failures

- **Issue:** [#1584](https://github.com/SquashMerge/trellis/issues/1584)
- **Owner ruling:** Proposed follow-up to literal exploration; the lookup guidance and its wire fields are submitted for ratification.
- **Date:** 2026-12-11
- **Ratification:** proposed, for ratification under the supervisor's delegation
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
- Candidates are at most five distinct `{kind,target}` pairs. Use the pair verbatim
  as Explore input with `schemaVersion:1` at the same index and configuration. A symbol
  target is its syntax ID, a file target is its indexed relative path, and a layer
  target is its authored name. Candidates can span kinds even when a kind was attempted.
  They do not resolve the miss, and `paths`, `limit`, and `offset` do not filter or page them.
- Suggestions are best-effort over the admitted names only. Symbol probes use the
  standalone find index, with at most 32 hits per distinct probe: the literal's leaf
  after the last `::`, and its first and last trigrams, when the leaf can be represented
  by the trigram index. File and layer names reuse the first 500 entries in their admitted
  inventories. File similarity uses the path for a slash-containing literal and the
  basename otherwise; symbol and layer similarity uses the leaf. Ranking uses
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

The full Explore schema extends the shared failure envelope with these fields and
`unsupported_target`. The advertised Explore envelope remains loose and unchanged in
shape. `toolVersion` is **60**; the default and all tool sets and their entry order
are unchanged.
