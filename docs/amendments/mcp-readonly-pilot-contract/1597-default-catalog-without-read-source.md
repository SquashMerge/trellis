# Amendment (#1597): cached range reads are opt-in, and declarations can include source

- **Issue:** [#1597](https://github.com/SquashMerge/trellis/issues/1597)
- **Owner ruling:** remove `trellis_read_source` from the default catalog and let `trellis_declaration` return a bounded body ([ruling](https://github.com/SquashMerge/trellis/issues/1597#issue-6861035241))
- **Date:** 2026-12-08
- **Ratification:** Ratified by the supervisor on 2026-12-08 under the owner's amendment-ratification delegation (2026-11-08): it implements the owner's #1597 ruling as written. Text cleared by Prime2 at 625463ba (PR #1615)
- **Amends:** [Protocol, negotiation and transport](../../mcp-readonly-pilot-contract.md#protocol-negotiation-and-transport), [Catalog compaction (#836)](../../mcp-readonly-pilot-contract.md#amendment-836-catalog-compaction), [Declaration (W3)](../../mcp-readonly-pilot-contract.md#trellis_declaration-w3), [Source ranges (W5)](../../mcp-readonly-pilot-contract.md#trellis_read_source-w5)

## Why

In the #1377 hard-set run, coding agents used `trellis_read_source` as their file reader.
It was the most-used tool, nearly half of its calls failed `range_too_large` against the
200-line cap, and each read carried about 4 KB of evidence. Coding agents can read files
themselves, so the tool added cost and failures without adding information. Use Trellis for
navigation and evidence, and your own file reader to open the paths and lines it returns.

## Tool catalog

*Amended by [#1744: one tool set, Explore, search and show](1744-tool-profiles.md): there is no `--tools`, and no other set.*

`trellis mcp` takes `--tools <set>`, which selects the tools a connection lists and
accepts:

- `default`, also when the flag is absent: the fourteen tools other than
  `trellis_read_source`, in their existing relative order.
- `all`: every tool, with `trellis_read_source` in its existing position and with its
  existing inputs, output and behavior, for clients without their own file access.

Both protocol modes list the selected set and accept only it: a `tools/call` naming a tool
outside the set fails as an unknown tool, with the protocol error `-32602`, before any
dispatch. Tool selection is independent of `--full-output-schemas`
([#1590](1590-small-output-schemas.md)), and the two flags combine. The
[#1571](1571-whole-catalog-counts.md) whole-catalog statements apply to the selected set.
Older catalog positions and counts that include W5 describe the `all` set.

The catalog frame budget of [#836](../../mcp-readonly-pilot-contract.md#amendment-836-catalog-compaction),
as amended by [#1376](1376-rules-for.md#budget) and [#1590](1590-small-output-schemas.md),
bounds the largest catalog, `--tools all --full-output-schemas`.

`toolVersion` is **50** (previously 49, #1590), because the catalog text changes.

*Amended by [#1744: `trellis_search`, and the `preview` tool set](1744-trellis-search.md): a `preview` set lists `trellis_explore` and `trellis_search`.*

## Declaration body

W3 adds the optional boolean input `includeBody`; a value of any other type fails
`invalid_request`. When it is absent or false, the result is unchanged.

A successful declaration with `includeBody:true` adds a closed `data.body` object with
`text` (string), `truncated` (boolean) and `omittedLines` (unsigned integer). Ambiguity and
failure responses have no body. The declaration and its body come from the same admitted
snapshot and verified cached file, including the document identity, length and digest
checks; there is no live-file read. The text is untrusted source data.

- **Selection.** The body is the longest whole-line prefix of the declaration's inclusive
  `data.lines` that fits within 200 lines, 16 KiB of raw bytes and the response frame. Lines
  are located and decoded as W5 does: by raw LF bytes, preserving CRLF and a missing final
  LF. The body therefore equals what W5 returns for `data.lines.start` through the last
  included line.
- **Truncation.** `omittedLines` counts the declaration's lines missing from `text`, and
  `truncated` is true exactly when it is nonzero. A body over a limit is trimmed and never
  fails with `range_too_large`. If even the first line is too large, `text` is empty and
  every line is omitted. A declaration without `lines` (an empty file) has an empty body
  with nothing omitted.
- **Encoding.** As in W5, the selected bytes are strictly decoded as UTF-8. If they are not
  valid UTF-8, the call fails `unsupported_encoding`, as the same W5 read would.
- **Frame.** The existing fixed response bound still applies when the record and evidence
  cannot fit with even an empty body.

The declaration's line range, evidence and envelope completeness fields keep their meaning.

## Text that points at the range reader

The default catalog's descriptions, the usage skills ([#1437](1437-usage-skills.md)) and
the `trellis install` instruction block no longer tell agents to use `trellis_read_source`.
The declaration description says to read source with the agent's own file reader, and
offers `includeBody`.
