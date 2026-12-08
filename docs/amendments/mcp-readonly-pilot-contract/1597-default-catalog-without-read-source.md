# Amendment (#1597): cached range reads are opt-in, and declarations can include source

- **Issue:** [#1597](https://github.com/SquashMerge/trellis/issues/1597)
- **Owner ruling:** remove `trellis_read_source` from the default catalog and let `trellis_declaration` return a bounded body ([ruling](https://github.com/SquashMerge/trellis/issues/1597#issue-6861035241))
- **Date:** 2026-12-08
- **Ratification:** proposed
- **Amends:** [Catalog advertisement](../../mcp-readonly-pilot-contract.md#amendment-836-catalog-compaction), [Declaration (W3)](../../mcp-readonly-pilot-contract.md#trellis_declaration-w3), [Source ranges (W5)](../../mcp-readonly-pilot-contract.md#trellis_read_source-w5)

**Tool catalog.** In both MCP protocol modes, plain `trellis mcp` lists and accepts the
fourteen existing tools other than `trellis_read_source`, in the same relative order.
`trellis mcp --tools all` restores `trellis_read_source` in its existing position with its
existing inputs, output and behavior. A call to a tool excluded from the connection's catalog
returns the protocol error for an unknown tool (`-32602`). Tool selection is independent of
`--full-output-schemas` ([#1590](1590-small-output-schemas.md)). Older catalog positions
that count W5 refer to the opt-in catalog. The catalog changes raise `toolVersion` to 50.
Use Trellis for navigation and evidence, and use your own file reader to open the paths
and lines Trellis returns.

**Declaration body.** W3 adds the optional boolean `includeBody`. When it is absent or false,
the result is unchanged. A successful declaration with `includeBody:true` adds a closed
`data.body` object with `text` (string), `truncated` (boolean) and `omittedLines` (unsigned
integer). Ambiguity and failure responses have no body. The declaration and its body come
from the same admitted snapshot and verified cached file, including the document identity,
length and digest checks. Text is untrusted source data. It is decoded with the same strict
UTF-8 and LF slicing as W5; there is no live-file read.

The body is the longest whole-line prefix of the declaration's inclusive `data.lines` that
fits within 200 lines, 16 KiB of raw bytes and the existing response frame. It preserves CRLF
and a missing final LF. An empty file returns an empty body; if even the first line is too large,
the body is empty and every line is counted as omitted. `omittedLines` counts the declaration
lines missing from `text`; `truncated` is true exactly when that count is nonzero. Exceeding a
body limit trims the excerpt instead of failing with `range_too_large`. The existing fixed
response bound still applies if the record and evidence cannot fit with even an empty excerpt.
The declaration's line range, evidence and envelope completeness fields retain their meaning.
