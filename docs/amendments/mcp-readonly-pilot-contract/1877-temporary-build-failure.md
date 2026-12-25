# Amendment (#1877): a temporary architecture build failure is retryable

- **Issue:** [#1877](https://github.com/SquashMerge/trellis/issues/1877)
- **Owner ruling:** [Explore and the `preview` set's `trellis_show` mark a temporary architecture build failure as retryable](https://github.com/SquashMerge/trellis/issues/1877#issuecomment-8042535823)
- **Date:** 2026-12-24
- **Ratification:** ratified by the owner, 2026-12-24
- **Amends:** [Result completeness, bounds and failure precedence](../../mcp-readonly-pilot-contract.md#result-completeness-bounds-and-failure-precedence)

**A temporary architecture build failure in Explore and the `preview` set's `trellis_show`.** When a call to one of them needs the architecture core of the head and rules it read, and their build last failed in a way that may pass, the call fails `store_unavailable` with `retryable:true` and a message saying that the build will be tried again. The daemon tries it again by itself, after 1, 2, 4, 8, 16 and 32 minutes and then every hour, until it succeeds or the head or rules change. A read by the browser, the CLI or another tool that reports the failure can bring the next attempt forward; attempts still run one at a time. A call to Explore or `trellis_show` starts no build.

A build failure that the same head and rules would repeat keeps its code and `retryable:false`. `store_unavailable` stays `retryable:false` for every other cause and in every other tool.
