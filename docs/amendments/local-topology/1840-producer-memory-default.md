# Amendment (#1840): rust-analyzer's default memory bound

- **Issue:** [#1840](https://github.com/SquashMerge/trellis/issues/1840)
- **Owner ruling:** "Default limit for rust-analyzer: 16 GiB, but at most half of the machine's memory, and never below today's 8 GiB." (owner, 2026-12-23, on [#1840](https://github.com/SquashMerge/trellis/issues/1840#issuecomment-7977808888))
- **Date:** 2026-12-23
- **Ratification:** Ratified by the supervisor on 2026-12-23 ([#1840](https://github.com/SquashMerge/trellis/issues/1840#issuecomment-7982024722)) under the owner's amendment-ratification delegation (2026-11-08). The supervisor ratified the sentence on a server stopped while a run waits for its start, as narrowed in the follow-up to #1844, on 2026-12-23 under the same delegation.
- **Amends:** [T09 — Semantic producer orchestration](../../local-topology.md#t09--semantic-producer-orchestration-21), [Automatic producer re-runs (#660)](../../local-topology.md#automatic-producer-re-runs-660)

With the calls that macros write (#1690), rust-analyzer's resident server passed 9 GiB on
Trellis's own repository. The old default of 8 GiB could stop it partway.

## The default

- **rust-analyzer** gets half of the machine's physical memory when `--memory-mib` is not
  given, at least 8192 MiB and at most 16384 MiB:

  | Machine | Default |
  |---|---:|
  | 16 GiB or less | 8 GiB, as before |
  | 24 GiB | 12 GiB |
  | 32 GiB or more | 16 GiB |

  When the system doesn't report its memory, the default is 8192 MiB.
- **Every other producer** keeps 8192 MiB. A Node producer's heap follows its bound, so a new
  default would change its plan.
- **`--memory-mib` always wins**, and its range is unchanged. The bound is still a limit, not a
  reservation. The machine's memory is read by the command that makes the plan, and the plan
  shows the bound that results. A container's own memory limit isn't read: give `--memory-mib`
  there.

On a machine with 16 GiB or less, a large Rust workspace can still reach the bound. Then the
run says so, as below.

## Existing approvals

An approval keeps the bound it stores until the next manual run that ends `imported`, and that
run stores its own. So `trellis producer plan` and `trellis producer run`, without
`--memory-mib`, give automatic runs the new default. Trellis never raises a stored 8192 by itself:
the record holds only the number, so the old default and an explicit `--memory-mib 8192` look the
same.

## A server stopped at its bound

This refines the memory bound of
[#1420: resident producer servers](1420-resident-producer-servers.md). The stop reason, in
`producer status` (`reason` and `lastExit.reason`), keeps its typed start and now names the
bound and the option:
`limit_exceeded: producer memory over <N> MiB; raise it with --memory-mib on a manual run`.

- A run whose server is stopped for this during a use records
  `resident: failed (<that reason>)`, not `resident: failed (end of output)`. An error in what
  the server wrote keeps its own reason, even when the server passed its bound meanwhile.
- A server stopped for this while a run waits for its start gives
  `resident: start failed (<that reason>)`, whichever run started the server. A run that comes
  once the server is being stopped finds an earlier run's failure: the back-off.
- scip-java's driver applies the bound to its Gradle daemon itself and exits, so such a run
  still records the end of its output. The driver's message is in `lastExit.stderrLines`, as
  before ([#1547](1547-java-resident.md)).
