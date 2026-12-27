# Agents

<!-- trellis:rules begin -->
rules summary
<!-- trellis:rules end -->

<!-- trellis:tools begin -->
## Trellis

Trellis indexes this checkout and serves it read-only through the `trellis` MCP server. Use it for structural questions about the code.

- Start with `trellis_explore` on `target:"."`, `kind:"workspace"`: the languages, the apps and what evidence each language has.
- Find code with `trellis_search`, by name or by meaning, instead of grep. Pass a hit's `kind` and `target` to `trellis_explore`.
- A function's answer has its declaration, callers and callees. Page a section with its `nextOffset` as `offset` and the answer's basis as `expectedBasis`. A `callers` list with status `complete` needs no grep for more calls by that name in the files it searched, but it doesn't cover other uses, such as callbacks or calls by another name or from another language.
- Read files with your own file-reading tool.
- Before finishing a change that crosses directories, read the workspace's rules: `target:"."`, `kind:"workspace"`, `aspects:["rules"]`.
- The skills `trellis:explore-checkout`, `trellis:impact-analysis`, `trellis:evidence-freshness` and `trellis:propose-rules` have the details.
<!-- trellis:tools end -->
