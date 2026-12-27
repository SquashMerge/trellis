# Agents

<!-- trellis:rules begin -->
rules summary
<!-- trellis:rules end -->

<!-- trellis:tools begin -->
## Trellis

Trellis indexes this checkout and serves it read-only through the `trellis` MCP server. Use it for structural questions about the code.

- Start with `trellis_explore` on `target:"."`, `kind:"workspace"`: the languages, the apps and what evidence each language has.
- Find code with `trellis_search`, by name or by meaning, instead of grep. Pass a hit's `kind` and `target` to `trellis_explore`.
- A function's answer has its declaration, callers and callees. Page a section with its `nextOffset` as `offset` and the answer's basis as `expectedBasis`. For a `complete` `callers` list, skip grep when you only need the measured calls by that name in the searched files. Search or trace other uses, such as callbacks or calls by another name or from another language.
- Read files with your own file-reading tool.
- Before finishing a change across directories, read the workspace's rules: `target:"."`, `kind:"workspace"`, `aspects:["rules"]`.
- The skills `trellis:explore-checkout`, `trellis:impact-analysis`, `trellis:evidence-freshness` and `trellis:propose-rules` have the details.
<!-- trellis:tools end -->
