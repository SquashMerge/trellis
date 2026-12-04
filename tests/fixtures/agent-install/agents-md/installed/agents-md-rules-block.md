# Agents

<!-- trellis:rules begin -->
rules summary
<!-- trellis:rules end -->

<!-- trellis:tools begin -->
## Trellis

Trellis indexes this checkout and serves it read-only through the `trellis` MCP server. Use it for structural questions about the code.

- Start with `trellis_workspace_describe`: it says what evidence each language has.
- Find code with `trellis_find_symbols` (names) or `trellis_search_symbols` (meaning), instead of grep.
- Read it with `trellis_declaration` and `trellis_read_source`, instead of reading whole files.
- Follow it with `trellis_references`, `trellis_outgoing_calls`, `trellis_incoming_calls` and `trellis_call_graph`.
- Before finishing a change that crosses directories, run `trellis_rules_check`.
- The skills `trellis:explore-checkout`, `trellis:impact-analysis`, `trellis:evidence-freshness` and `trellis:propose-rules` have the details.
<!-- trellis:tools end -->
