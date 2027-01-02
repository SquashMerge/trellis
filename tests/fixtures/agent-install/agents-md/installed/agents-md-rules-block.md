# Agents

<!-- trellis:rules begin -->
rules summary
<!-- trellis:rules end -->

<!-- trellis:tools begin -->
## Trellis

Trellis indexes this checkout and serves it read-only through the `trellis` MCP server. Use it for structural questions about the code.

- For a name in code, ask `trellis_search` before grep. It lists declarations with that name, and can show the first callers of a lone function, method or constructor. Several words search by meaning.
- For callers and uses of any declaration, pass `target` to `trellis_explore` with `kind:"symbol"`, `aspects:["callers"]`, `limit:50`. Next page: `nextOffset` as `offset`, the basis as `expectedBasis`. With all pages at one basis, skip grep for calls by that name in the searched files if the list is `complete` (covers measured calls) or has `callsInText` (every direct call as written). Search for calls by another name, from macros or in unread files, and for other uses.
- Grep is enough for messages, configuration and docs, or a few known files.
- If `.trellis/rules.toml` exists: before finishing a change across directories, read the rules: `target:"."`, `kind:"workspace"`, `aspects:["rules"]`.
- The skills `trellis:explore-checkout`, `trellis:impact-analysis`, `trellis:evidence-freshness` and `trellis:propose-rules` have the details.
<!-- trellis:tools end -->
