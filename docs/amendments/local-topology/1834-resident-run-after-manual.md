# Amendment (#1834): a manual import is due one resident run

- **Issue:** [#1834](https://github.com/SquashMerge/trellis/issues/1834)
- **Owner ruling:** fix #1834 in 0.3 (owner, 2026-12-22)
- **Date:** 2026-12-22
- **Ratification:** Ratified by the supervisor on 2026-12-22 under the owner's amendment-ratification delegation (2026-11-08). The design is the supervisor's decision of the same day: only for a producer whose resident run adds evidence and has a usable driver, never over a manual run's other settings, and with a failure kept visible.
- **Amends:** [Automatic producer re-runs (#660)](../../local-topology.md#automatic-producer-re-runs-660), [Automatic producer re-runs in contract v1](../../semantic-evidence/contract-v1.md#automatic-reruns-660)

A manual `producer run` is always a batch run
([#1420](1420-resident-producer-servers.md)). Its import therefore lacks what only a resident
run writes, today the calls that macros write
([#1690](../contract-v1/1690-generated-uses.md)). Before this amendment, nothing restored them
until an edit.

**A third way to be due.** Besides D4's (a) and (b), and #1416's reconciliation, producer P is
due at the head when all of these hold:

- P's table has `enabled = true` and `resident = true`.
- P's resident run writes evidence that its batch command does not. This is a property of P's
  resident row. Today only rust-analyzer's row has it.
- P's resident driver is present and qualified when the decision is made, by the check the run
  itself makes ([#1419](1419-rust-analyzer-resident.md)). Without one, a run would add nothing.
  A driver installed later is found at the next evaluation, within the 60 s backstop.
- P's approval has the trust profile that manual run used. The approval is written after the
  import publishes, so a crash in between leaves an older one, whose trust must not apply to
  a run that replaces this import.
- P's selected raw batch at the head is a full batch written by a manual `producer run`: the
  run its descriptor names has `origin: manual` in its run record.
- That run used the settings an automatic run would use at the head: the record's
  `settingsSha256` equals the digest of the settings derived there without overrides. A manual
  run with, for example, `--cargo-features` is so never replaced until D4 makes P due, as
  before.

A run record that is missing or malformed, or settings that can't be derived, never make P due.
While an I/O error keeps the record from being read, P is not due either, and the record is read
again at the next evaluation. A pickup or an external import never does.

These are evaluated only for a P whose approval is valid, that no other reason makes due, and
that has no failed automatic run at the head.

**No start on an unread head.** The owner starts nothing, for this reason or D4's, while a read
of the index that a decision needs has failed, whichever producer needs it. After an automatic
run's import, it so never decides on the head from before it. It tries the read again at the
next signal or after 1 s, a wait that doubles up to the 60 s backstop.

**What does not change.** The approval, the quiet period, `minIntervalSecs`, the gates, the
strict basis, supersession and preemption apply as to any automatic run. A manual run still
never starts or uses a resident server.

**It ends.** Each manual import is followed by at most one automatic import. That import
replaces the selection with a run of `origin: auto`, whether its resident use succeeded or it
fell back to the batch command (a failed use, back-off, or a driver that went away after the
decision), so P is no
longer due for this reason. A run that ends without an import follows D8. All of this is read
from the published head and the run records, so a restart decides the same.

**A failure of that run (D8, D10).** P reads `failed` with `automatic re-run failed: <code>` in
`producer status` and is not started again at that head, before or after a restart. When P is
due for this reason only, its selected import is current, so the failure is not a re-import
reason: P's languages do not read `needsReimport` for it. The same holds after a manual run
that repairs a failed automatic run at the same head, with whatever settings, when P has
`resident = true` and its resident run adds evidence: the label goes, and `producer status` keeps
showing the failure until the head changes. For any other P the status returns to `idle`. While
the run is `scheduled` or `running`, P's languages read `catchingUp`, as for any automatic run.

The MCP schemas, the database schema and the run record keep their form.
