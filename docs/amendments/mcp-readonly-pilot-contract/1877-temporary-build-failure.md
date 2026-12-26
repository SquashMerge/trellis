# Amendment (#1877): a temporary architecture build failure is retryable

- **Issue:** [#1877](https://github.com/SquashMerge/trellis/issues/1877)
- **Owner ruling:** [Explore and the `preview` set's `trellis_show` mark a temporary architecture build failure as retryable](https://github.com/SquashMerge/trellis/issues/1877#issuecomment-8042535823)
- **Date:** 2026-12-24
- **Ratification:** ratified by the owner, 2026-12-24; the wording below was revised on 2026-12-25 and is pending the owner's approval
- **Amends:** [Result completeness, bounds and failure precedence](../../mcp-readonly-pilot-contract.md#result-completeness-bounds-and-failure-precedence), [One computation per revision](../../architecture-view.md#one-computation-per-revision-556)

**Temporary build failures in Explore and `trellis_show`.** Some calls to these tools need the architecture build for the head and rules they read. If the daemon has given up on that build for now, because of a failure that may pass, the call fails `store_unavailable` with `retryable:true` and a message saying that the build will be tried again. The call starts no build, so calling again at once usually gives the same answer.

**The next attempts.** While the checkout is active, the daemon tries the build again by itself until it succeeds, fails permanently, or the head or rules change. The first attempt is due about a minute after the failure. The wait doubles after each further failure, up to an hour. Other reads, such as the browser's and the CLI's, report the failure only once, and that can bring an attempt forward. Until that attempt ends, Explore and `trellis_show` can answer `building`.

**Permanent failures.** Invalid rules (`invalid_rules`), an exceeded work bound (`bounded_work`) and corrupt index data (`store_unavailable`) are `retryable:false`. The build isn't tried again while that head and those rules are current.

`store_unavailable` stays `retryable:false` for every other cause and in every other tool.
