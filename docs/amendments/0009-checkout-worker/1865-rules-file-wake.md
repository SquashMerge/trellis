# Amendment (#1865): a rules file change only wakes the worker

- **Issue:** [#1865](https://github.com/SquashMerge/trellis/issues/1865)
- **Owner ruling:** a change to a project's rules file wakes the background worker without raising the watcher generation, an exception to §8 ([2026-12-24](https://github.com/SquashMerge/trellis/issues/1865#issuecomment-8033367239))
- **Date:** 2026-12-24
- **Ratification:** ratified by the owner, 2026-12-24
- **Amends:** [8. Signals carry no truth, and wakes cannot be lost](../../semantic-evidence/decisions/0009-checkout-worker.md#8-signals-carry-no-truth-and-wakes-cannot-be-lost)

A dropped watcher event that may have changed a rules file wakes the worker without changing
the watcher generation. Its durable condition is the file on disk, which the worker compares
after every step. The rule that every sender updates its durable or sticky condition first is
unchanged.
