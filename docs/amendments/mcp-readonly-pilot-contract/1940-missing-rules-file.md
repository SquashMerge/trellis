# Amendment (#1940): a missing rules file is an answer

- **Issue:** [#1940](https://github.com/SquashMerge/trellis/issues/1940)
- **Owner ruling:** the three sentences below are approved, including the loss of the pointer to `trellis_propose_rules` that the error had (owner, 2026-12-25)
- **Date:** 2026-12-25
- **Ratification:** ratified by the owner
- **Amends:** [#1744 rules and endpoints](1744-explore-workspace-target.md#rules-and-endpoints), [#1744 prospective files](1744-explore-parity.md#prospective-files), [#1584 closed output and rows](1584-explore.md#closed-output-and-rows)

1. When the checkout has no rules file, Explore leaves `rules` out as
   `{aspect:"rules",reason:"rules_not_found"}` in `data.omitted` and answers the other
   sections. If `rules` was the only one, the call succeeds without a section.
2. This holds whether `rules` was asked for or is a default, and also for a file that isn't
   indexed yet. It never waits for the architecture build because of `rules`.
3. A rules file that can't be read or parsed still fails the call. So does a missing one for a
   `kind:"rule"` target, a rules diff or proposal, and the CLI.
