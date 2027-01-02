# Amendment (#2135): say that the architecture build has ended

- **Issue:** [#2135](https://github.com/SquashMerge/trellis/issues/2135)
- **Owner ruling:** none yet; this text waits for the owner
- **Date:** 2027-01-02
- **Ratification:** proposed, for the owner
- **Amends:** [#2182 Explore asks for the architecture build it needs](2182-explore-asks-for-the-build.md#amendment-2182-explore-asks-for-the-architecture-build-it-needs), [After the deadline](../../mcp-readonly-pilot-contract.md#result-completeness-bounds-and-failure-precedence)

**When a call has waited for the architecture build, that build has ended, and the read that follows isn't finished at the deadline,** the call still fails with `deadline_exceeded` and `retryable:true`. It now also says what happened. The message is: "The architecture build this call waited for has ended, but there was no time left to read its result. Ask again."

This applies to Explore, and to `trellis_show` for a symbol named by a Rust module path. It applies only if the index version and the rules file are, as far as the daemon knows, still the ones the call waited for; otherwise #2182 decides. The answer says nothing about whether the target exists or whether the build succeeded; the next call finds out. A call that didn't wait for the build keeps the plain message.

**Why not `building`:** it means that the build is running or has been asked for (#2182), and here neither is true. `deadline_exceeded` is already retryable, so only the explanation is missing.
