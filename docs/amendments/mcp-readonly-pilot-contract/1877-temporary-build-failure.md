# Amendment (#1877): a temporary architecture build failure is retryable

- **Issue:** [#1877](https://github.com/SquashMerge/trellis/issues/1877)
- **Owner ruling:** [Explore and the `preview` set's `trellis_show` mark a temporary architecture build failure as retryable](https://github.com/SquashMerge/trellis/issues/1877#issuecomment-8042535823)
- **Date:** 2026-12-24
- **Ratification:** ratified by the owner, 2026-12-24; the wording below was revised on 2026-12-25 and is pending the owner's approval
- **Amends:** [Result completeness, bounds and failure precedence](../../mcp-readonly-pilot-contract.md#result-completeness-bounds-and-failure-precedence)

**A temporary architecture build failure in Explore and `trellis_show`.** Some calls to these tools need the architecture build of the head and rules they read. When the daemon has published a temporary failure for that build, the call fails `store_unavailable` with `retryable:true` and a message saying that the build will be tried again. The call starts no build, and calls after it can get the same answer.

**The next attempts.** The daemon tries the build again by itself, one attempt at a time, until it succeeds, fails permanently, or the head or rules change. The next attempt is due one minute after a temporary failure. After each further one the wait doubles, up to one hour. It starts with the daemon's next work on the checkout after that. An attempt that a busy store stops stays due and is made with the daemon's later work. A read by the browser or the CLI that reports the failure can also bring the next attempt forward.

**Other failures.** A build failure that the daemon classifies as permanent keeps its code and `retryable:false`, and isn't tried again while that head and those rules are current. `store_unavailable` stays `retryable:false` for every other cause and in every other tool.
