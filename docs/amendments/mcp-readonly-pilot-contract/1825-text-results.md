# Amendment (#1825): whole results in the text, opt-in

- **Issue:** [#1825](https://github.com/SquashMerge/trellis/issues/1825)
- **Owner ruling:** the owner approved [#1825](https://github.com/SquashMerge/trellis/issues/1825) on 2026-12-22: an opt-in setting that puts the whole answer in the text, with everything unchanged for other clients
- **Date:** 2026-12-22
- **Ratification:** Ratified by the supervisor on 2026-12-22 under the owner's amendment-ratification delegation (2026-11-08): the option name and the bounds rule below
- **Amends:** [Protocol, negotiation and transport](../../mcp-readonly-pilot-contract.md#protocol-negotiation-and-transport), [Result completeness, bounds and failure precedence](../../mcp-readonly-pilot-contract.md#result-completeness-bounds-and-failure-precedence), [Hand-reviewed contract checks](../../mcp-readonly-pilot-contract.md#hand-reviewed-contract-checks-not-executed-tests)

Some MCP clients show the model only a tool result's text, so it never sees the data in
`structuredContent`. Google's Antigravity CLI is one. `trellis mcp --text-results` is for
them. Without the option nothing changes: every line is byte-identical, the catalog
included, so `toolVersion` is unchanged.

With `--text-results`, in both protocol modes and with every `--tools` set:

- **Results.** Each `tools/call` result, success or failure, has one text block and no
  `structuredContent`. The text is the compact JSON of exactly the envelope that
  `structuredContent` would have held; it replaces the summary (W7), so the data is sent
  once. Here the text *is* the result to decode. `isError`, `resultType` and the JSON-RPC
  ID are unchanged. Every fact a summary states is in the envelope. The only words that go
  are `trellis_call_graph`'s hint `compact:true fits more` on a full-detail answer cut for
  response bytes: the envelope still has the cut and `responseOmitted`'s counts, and the
  tool's input schema says what `compact:true` allows.
- **Catalog.** No tool advertises an `outputSchema`. Names, order, descriptions, input
  schemas and annotations are those of the same `--tools` set without the option.
- **Everything else** is unchanged: protocol errors, discovery, prompts, skills, events,
  validation, deadlines and cancellation.
- **`--full-output-schemas`** can't be combined with it: the command refuses both.

**Bounds.** Clipping and paging are decided exactly as without the option, on the result in
its default form: the 65,536-byte response cap, the 24,576-byte page target, and the typed
`response_too_large` and `range_too_large` failures. So the same call at the same state
carries the same data, the same `nextOffset` and the same truncation reason either way.
What differs is the line on the wire. JSON inside a JSON string escapes each `"` and `\`,
one more byte each, so a tool result's line can exceed 65,536 bytes. It is always under
twice that, 131,072 bytes. That is only transport escaping: the text the client decodes is
smaller than the default form's line. Nothing is cut to fit, and `Limits.responseBytes`
keeps its value and its meaning, the cap on the default form.

*Amended by [#1852: a compact Explore answer has a smaller page in this mode, and the relay tells the daemon](1852-short-compact-answers.md#the-text-mode-page).*

**MCP.** Both supported revisions allow this. `outputSchema` is optional, and structured
results are required only of a tool that advertises one. Both also say that a tool with
structured content SHOULD return its serialized JSON in a text block. The default still
sends a summary instead, so that clients forwarding both don't pay twice.

**Where.** The option belongs to the `trellis mcp` process, which rewrites the complete
lines it is about to write to its client. The daemon isn't told, so results the relay makes
itself, such as `daemon_unavailable`, take the same form. The mode is never guessed from the
client's name.
