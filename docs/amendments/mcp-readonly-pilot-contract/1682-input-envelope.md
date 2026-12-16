# Amendment (#1682): advertised input schemas without bounds

- **Issue:** [#1682](https://github.com/SquashMerge/trellis/issues/1682)
- **Owner ruling:** advertise an input envelope by default: each tool's input schema keeps its property names, types, enums, required fields, selector structure and short descriptions, and drops patterns and length and range bounds; the server still validates every call against the full input schema, and the full schemas stay available (#1682, owner-approved for filing and building after #1673, 2026-12-13)
- **Date:** 2026-12-13
- **Ratification:** proposed, for ratification under the supervisor's delegation
- **Amends:** [Protocol, negotiation and transport](../../mcp-readonly-pilot-contract.md#protocol-negotiation-and-transport), [Amendment (#1590): small advertised output schemas](1590-small-output-schemas.md#amendment-1590-small-advertised-output-schemas), [Amendment (#1673): short descriptions, visible selectors and a flat `data` envelope](1673-short-descriptions.md#amendment-1673-short-descriptions-visible-selectors-and-a-flat-data-envelope)

`toolVersion` is **69** (previously 68, #1700 by #1715), because the catalog changes. No tool accepts or
returns anything different: the server validates every call exactly as before, with the same
codes and messages, and describe's `toolVersion` is the constant 69.

- **Why.** After #1673, OpenCode code mode's discovery of the default catalog was 18,474
  bytes, resent on every later turn. The rendered input signatures were about 10 KB of it,
  and a third of that was validation detail an agent doesn't need to form a call:
  `@pattern`, `@minLength`/`@maxLength` and `@minimum`/`@maximum` tags.
- **What `tools/list` advertises.** By default each tool's `inputSchema` is its full input
  schema without the bound keywords `pattern`, `minLength`, `maxLength`, `minimum`,
  `maximum`, `exclusiveMinimum`, `exclusiveMaximum`, `multipleOf`, `minItems`, `maxItems` and
  `uniqueItems`, by one rule shared by every tool (`src/mcp/input_envelope.rs`). Everything
  else stays: property names, `type`, `const`, `enum`, `required`,
  `additionalProperties:false`, `$defs` and `$ref`, the selector choices of #1673,
  `if`/`then`/`else`, `default`s and descriptions. Dropping a bound only widens what a schema
  accepts, except in three places, each handled:
  - under `not` it would narrow it, so `not` subschemas are kept as written;
  - under `if` it would change which branch applies, so `if` subschemas are kept as written;
    none of these references a definition;
  - under `oneOf` it can let a second alternative match a call only one matched, which
    `oneOf` would then refuse. So every `oneOf` is advertised as `anyOf` (beside an existing
    `anyOf`, as an `anyOf` added to `allOf`): a call that matches exactly one alternative
    matches at least one. #1673's selector wraps are advertised as `allOf:[{anyOf:[…]}]`;
    code-mode renderers draw `anyOf` and `oneOf` alike, so every parameter still renders.
- **The supported fragment.** The rule is built for the JSON Schema the catalog's input
  schemas use, and the guarantee below is for that fragment only. It is defined by an
  allowlist, failing closed: a schema may use only the keywords the catalog's inputs use
  (`properties`, `$defs`, `additionalProperties`, `items`, `allOf`, `anyOf`, `oneOf`, `not`,
  `if`, `then`, `else`, `$ref`, `type`, `required`, `enum`, `const`, `default`,
  `description`) and the bound keywords above. Every `$ref` names a root definition
  (`#/$defs/<name>`), so none points into a combinator's internals or anywhere a renaming
  could move, and no `$ref` sits under `not` or `if`.
  Definition names, in `$ref`s and in `$defs`, are plain: no `%`, `~` or `/`, so percent-decoding and JSON Pointer unescaping can't move a reference. Property names, definition names and the
  values of `const`, `enum`, `default` and `description` are opaque. Any other keyword in
  schema position is refused, whether it changes evaluation (`contains` with `maxContains`,
  where dropping a bound can add a match; the legacy `dependencies`, which Ajv still applies
  and which could hide a `not` or a `$ref`) or is simply unknown. Building the envelope of a
  full input schema outside the fragment fails (a debug assertion, which a test over every
  catalog input exercises), rather than rewriting it. An input that needs another keyword
  amends this rule first.
- **The advertised input is a validation superset.** Within that fragment, the advertised
  input schema accepts every call the full one accepts, and some it refuses. It is a guide for forming calls, not
  the validating schema: the server's argument validation (`tools::check`), which the full
  input schemas describe, is authoritative. Clients must not treat the advertised bounds as
  complete, and must not refuse or rewrite a call only because the advertised schema has no
  bound for it, or because it matches more than one advertised alternative. A call that
  breaks a bound the advertised schema leaves out fails exactly as it did before: with
  `invalid_request` and the message naming the field (#769, #1673), or, for an out-of-range
  `limit` or references `depth`, with `range_too_large` and its generic message.
- **Bounds an agent routinely meets are in the descriptions.** Every `limit` says "At most
  50."; call graph `depth`, `maxNodes` and `maxCalls` say at most 5, 150 and 500; references
  `depth` says 1 to 32; `trellis_rules_for`'s `paths` says 1 to 20 distinct paths;
  `trellis_rules_diff`'s `patch` says at most 16,384 UTF-8 bytes. Search's `query` (1–1024
  bytes) and explain's `groupBy` (max 20) already said so. These descriptions are in the full
  schemas too, within #1673's description budgets.
- **The full schemas.** `trellis mcp --full-output-schemas` advertises each tool's full input
  schema as well as its full output schema, for clients that validate with them or generate
  code from them. The flag keeps its name. With it, the catalog differs from the one
  without this change only in the descriptions above.
- **Measurements.** Discovery as OpenCode code mode renders it (`search({namespace:"trellis"})`,
  UTF-8 bytes, `tests/codemode-signature.mjs`): the default catalog goes from 18,474 to
  15,326 bytes, and `--tools explore` from 1,256 to 1,160 (measured at `toolVersion` 67; against
  main with #1700's `offset`, the default goes from 18,604 to 15,434). A test allows up to
  15,872 and 1,216 bytes. The modern default `tools/list` frame with the largest
  request ID goes from 29,123 to 25,295 bytes (budget 65,536), and the full catalog's, with
  the new descriptions, from 248,378 to 248,815 bytes (cap 262,144); the per-entry budgets
  are unchanged. The rendered input signatures go from 10,279 to 7,131 bytes.
- **Checks.** A Rust test generates, from every tool's full input schema, calls that each
  break a bound (a string one past `maxLength` or short of `minLength`, an integer one past
  `maximum` or below `minimum`, a value its `pattern` refuses, too many, too few or repeated
  items) from hand-written valid calls that between them set every property. A broken call
  may break other bounds too (four statuses are also a repeat). The test requires
  every bound keyword of every full input schema to be broken by at least one call, the
  server to accept every valid call and reject every broken one, and the advertised schemas
  to have no bound left. The cases, with the server's codes and both schemas, are blessed into
  `tests/fixtures/mcp/input-cases.json`, and a node test checks with Ajv that the full schema
  accepts every valid call and refuses every broken one, and that the advertised schema
  accepts them all. The fixture also carries a schema whose bounds alone tell its `oneOf`
  alternatives apart, with calls the full schema accepts: the advertised form accepts them,
  and the same form with `oneOf` kept refuses one. No advertised input has a `oneOf`. A test
  checks every catalog input is in the supported fragment, and that schemas outside it (a
  `contains` with `maxContains`, `dependencies` hiding a `not` or a `$ref`, an unknown
  keyword, a `$ref` into `#/allOf/0/oneOf/0`, a `$ref` under `not` or `if`, among others) are
  refused.
- **Supersedes** the #1673 note that an advertised input form without bounds is not part of
  that amendment, the #1590 sentence that `--full-output-schemas` advertises the full output
  schemas (it now advertises the full input schemas too), and, for the advertised catalog
  only, the "closed input schema below" of the `tools/list` paragraph: each input schema
  below, as amended, is the validating one, and stays closed (`additionalProperties:false`)
  as advertised.
