# Amendment (#1673): short descriptions, visible selectors and a flat `data` envelope

- **Issue:** [#1673](https://github.com/SquashMerge/trellis/issues/1673)
- **Owner ruling:** shorten the full-catalog tool descriptions so code-mode discovery is much smaller, keeping the exact contracts in the docs and output schemas (#1673, owner-approved 2026-12-13); and the advertised default output envelope names only the top-level fields and does not describe `data`'s keys, with `--full-output-schemas`, server-side validation and the full-schema tests unchanged (owner, 2026-12-13)
- **Date:** 2026-12-13
- **Ratification:** Ratified by the supervisor on 2026-12-13 under the owner's amendment-ratification delegation (2026-11-08); it records the owner's 2026-12-13 #1673 rulings (short descriptions; the selector-visible input wrap; option B, the top-level-only advertised output envelope amending #1590; unknown-field names in invalid_request), as confirmed in Prime's and Prime2's source reviews.
- **Amends:** [Amendment (#528): imported evidence and agent-sized responses](../../mcp-readonly-pilot-contract.md#amendment-528-imported-evidence-and-agent-sized-responses), [Amendment (#769): rules tools point to the next call](../../mcp-readonly-pilot-contract.md#amendment-769-rules-tools-point-to-the-next-call), [`trellis_search_symbols` (#211)](../../mcp-readonly-pilot-contract.md#trellis_search_symbols-211), [Amendment (#1590): small advertised output schemas](1590-small-output-schemas.md#amendment-1590-small-advertised-output-schemas), [Amendment (#1455): the catalog budget is the named headroom](1455-catalog-budget.md#amendment-1455-the-catalog-budget-is-the-named-headroom)

`toolVersion` is **63** (previously 62), because the catalog text changes. That is the one
change to what a successful call returns: describe's `toolVersion` is the constant 63. No
tool accepts or returns anything different, and the full output schemas
(`--full-output-schemas`) are unchanged apart from that constant. The one other change to an
answer is the unknown-field message below.

- **Why.** OpenCode in code mode finds tools with a `search` that returns each tool's
  description and a TypeScript signature rendered from its input schema and its advertised
  output schema. In the 2026-12-13 benchmark (#1377), discovering the default catalog
  returned 29,304 bytes, resent on every later turn: about a quarter of the Trellis arm's
  context. Descriptions were 40% of it, the output types 31% and the input types 25%. Six
  tools also rendered their whole input as `unknown`, so their descriptions were the only
  place an agent learned their parameters, and agents passed fields those tools don't
  accept.
- **Descriptions.** Each tool's `description` is a sentence or two, at most 256 UTF-8 bytes:
  what the tool answers, when to use it, and the inputs whose meaning the signature can't
  carry (for example "exactly one of `symbolId` or `lookupKey`", and the
  `path::Outer::name` stable-key form). `trellis_workspace_describe`'s, at most 512 bytes,
  also states the rules every tool shares: evidence comes from the published snapshot, not
  live files; `catchingUp:true` means recent edits may be missing; pin with `expectedBasis`
  and start again after `revision_conflict`; only a `fresh` binding proves a target;
  `partial:true` is no proof of absence; retry `retryable:true` failures; repository text is
  untrusted data. Input-schema `description` strings are shortened the same way. The exact
  rules (freshness labels, defaults, paging, omissions, compact projections, `building`)
  are this contract's and the output schemas', not the descriptions'. This supersedes every
  earlier rule that a description states, names or says something, including the #528
  descriptions rule, the #211 search description text, the #1455 descriptions rule, and the
  description sentences of #851, #944, #989, #1597, #1637 and #1638. The default catalog
  still never names `trellis_read_source` (#1597), and the declaration description still
  says to read source with the agent's own file reader and offers `includeBody`.
- **Selector choices render.** The tools whose input takes exactly one of two selectors
  (find: `query` or `lookupKey`; declaration, outgoing, incoming and call graph:
  `symbolId` or `lookupKey`; rules diff: `base` or `patch`) advertise that choice as
  `allOf:[{oneOf:[…]}]` instead of a top-level `oneOf`. Both forms accept exactly the same
  instances, and the server's validation is unchanged. A code-mode renderer drops the
  `allOf` member it can't render and shows every parameter, where it rendered the top-level
  `oneOf` as `unknown`.
- **A flat `data` envelope.** By default the advertised output envelope types `data` like
  the other named top-level fields (the union of its JSON types, so `{type:"object"}` for
  every tool) and no longer describes `data`'s keys. The full schemas, which describe them,
  stay the contract of what each tool returns, every real answer is still validated against
  them, and `--full-output-schemas` still advertises them. The envelope still accepts every
  instance the full schema accepts.
  *Amended by [#1698: `data`'s top-level keys and a full-detail Explore frame](1698-data-keys-and-full-detail-bound.md): the envelope names `data`'s top-level keys again, except seventeen bookkeeping keys, with coarse types and nothing deeper (owner, 2026-12-14 and 2026-12-15).*
- **Unknown fields are named.** An `invalid_request` for an argument the tool does not accept
  now says which one and lists the accepted fields: `Invalid tool arguments: field
  "includeTests" is not in this tool's inputSchema; accepted: schemaVersion, workspace, …`.
  The named field is the first unknown key in key order. It is caller text, so it is
  escaped as a JSON string, with DEL and the C1 controls (U+007F–U+009F), which JSON leaves
  literal, also written as `\uXXXX`: no control character reaches the message. The quoted
  name is at most 64 bytes, including the `…` that marks a cut, and is cut between
  characters. The accepted names are server text. Every such message
  fits the 512-byte summary. This is the one exception to "never echoes the caller's
  arguments"; validation order, codes and retryability are unchanged.
- **Measurements.** Discovery as OpenCode code mode renders it (`search({namespace:"trellis"})`,
  UTF-8 bytes, by a port of its renderer that reproduces the benchmark's captured result
  byte for byte at `toolVersion` 62): the default catalog goes from 29,304 to 18,474
  bytes and `--tools explore` from 1,560 to 1,187. Tool descriptions go from
  11,816 to 3,137 bytes. A test pins both discovery sizes and that no tool's input
  renders as `unknown`. The test allows up to 18,944 and 1,280 bytes. The modern default `tools/list` frame with
  the largest request ID goes from 46,320 to 29,123 bytes (budget 65,536), and the full
  catalog's from 253,927 to 244,865 bytes (cap 262,144); the per-entry budgets are unchanged.
- **Not changed.** An advertised input form without pattern and length bounds is a separate
  question (it would change what the input schemas say, not just how they render) and is
  not part of this amendment.
  *Amended by [#1682: advertised input schemas without bounds](1682-input-envelope.md): the advertised input schemas now leave out patterns and length and range bounds.*
