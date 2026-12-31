# Agents

<!-- trellis:rules begin -->
rules summary
<!-- trellis:rules end -->

<!-- trellis:tools begin -->
## Trellis

Trellis indexes this checkout and serves it read-only through the `trellis` MCP server. Use it for structural questions about the code.

- Looking for a name in code? Ask `trellis_search` before grep; it lists declarations with that name. Several words search by meaning.
- For callers, pass `target` to `trellis_explore` with `kind:"symbol"`, `aspects:["callers"]` (default 6 rows; pass `limit:50` or page with `nextOffset` and `expectedBasis`). For a `complete` `callers` list, skip grep when you only need the measured calls by that name in the searched files. Search or trace other uses, such as callbacks or calls by another name or from another language.
- Grep is enough for messages, configuration and docs, or a few known files.
- If `.trellis/rules.toml` exists: before finishing a change across directories, read the rules: `target:"."`, `kind:"workspace"`, `aspects:["rules"]`.
- The skills `trellis:explore-checkout`, `trellis:impact-analysis`, `trellis:evidence-freshness` and `trellis:propose-rules` have the details.
<!-- trellis:tools end -->
