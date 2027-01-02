# Amendment (#2182): Explore asks for the architecture build it needs

- **Issue:** [#2182](https://github.com/SquashMerge/trellis/issues/2182)
- **Owner ruling:** this text is approved, as long as a build that takes longer than a call waits doesn't make the call time out; the section on a question that is read again after waiting, its exception in the last paragraph and the pointers for both were approved afterwards (owner, 2027-01-01)
- **Date:** 2027-01-01
- **Ratification:** ratified by the owner, 2027-01-01
- **Amends:** [#1584 admission, hints and fit](1584-explore.md#admission-hints-and-fit), [#1744 workspace declaration](1744-explore-workspace-target.md#declaration), [#1705 rule targets](1705-explore-rule-targets.md#rule-targets), [#1313 a queued catch-up](../../mcp-readonly-pilot-contract.md#amendment-1313-t10b-a-head-whose-semantic-catch-up-is-queued-is-built-on-the-catch-up), [After the deadline](../../mcp-readonly-pilot-contract.md#result-completeness-bounds-and-failure-precedence)

The architecture build finds apps, layers, endpoints, references and rule results. After an edit, the daemon skips it while new type checker evidence for that index version is still to be added. It builds once the evidence is in, if adding it ends without a new version, or as soon as a question asks (#1313). Explore never asked, so it could answer `building` for minutes although nothing was being built.

**Explore asks.** When an Explore question needs a build result that is missing, Explore asks the daemon for the build and waits for it, as `trellis rules check` and the browser do. `trellis_show` does the same for a symbol named by a Rust module path (`a::b::f`), its only target that needs the result. Explore still doesn't run the build itself. Asking for it starts no type checker run and queues no index request.

**Which questions need the result:**

- **An indexed file:** `declaration`, `references`, `rules` or `endpoints`.
- **A folder:** these, or `structure`.
- **The workspace:** `rules`, `endpoints` or `structure`. `declaration`, the overview, asks too but doesn't wait for the build: it gives `building` as the state of its apps.
- **A symbol:** `endpoints`. If it is named by a Rust module path, finding it needs the result, whatever the section.
- **An app, a layer, an endpoint or a rule:** finding it needs the result, whatever the section.
- **A target without `kind`:** finding it needs the result, except where #2134 answers without it.

Without a rules file, `rules` is no reason to ask, and a built-in rule chosen with `kind:"rule"`, or an instance of a rule, fails with `rules_not_found` without asking (#1940). Other questions, such as `callers` of a symbol or `metrics` of a file, don't ask.

**When `building` may be said.** Only while the build that the question needs is running or has been asked for. If that build has failed, the answer is the failure, and the question starts no new attempt. The workspace overview then says `invalidRules` or `unavailable` for its apps; until now it said `building` when the whole build had failed.

**Once the index has a new version,** a build for the old one stops, as before, and a question about the new one asks again. There is at most one build at a time per checkout, and adding new evidence to the index never waits for a build to finish.

**When a question is read again after waiting for the build,** that read has until the deadline, as before (#1584). If it isn't finished by then, and the current index version or rules file differs from the one the question waited for, Explore answers from what the daemon already knows, instead of with `deadline_exceeded`:

1. **The question's `expectedBasis` is no longer current:** `revision_conflict`, with the current version. `trellis_show` gives its usual outcome `stale`.
2. **The daemon can tell, without this read, that the question still needs the build for the current state, and that build has no result yet:** `building`, with the current version as the basis and the progress of that build. If it is neither running nor waiting to start, the call asks for it first; if that isn't possible, this case doesn't apply. For a file, the daemon assumes that it still exists.

The call gets no extra time. This `building` doesn't say whether the target still exists; the next call looks it up as usual.

In every other case the call still fails with `deadline_exceeded`, for example if the build has finished or failed and only the read takes too long, if the checkout can't be checked in time, or if only the read could tell whether the question still needs the build, as for a plain name without `kind`, which #2134 may answer without it. A cancelled call gets no answer, as before.

*Amended by [#2135: say that the architecture build has ended](2135-the-build-has-ended.md).*

**Everything else stays:** when the index starts (#2083), the order and the exceptions of a lookup (#2134, #1940), the folder's `structure` match (#1744), retries after a failed build (#1877), and, except as described above, how a call handles a new index version (#1584).
